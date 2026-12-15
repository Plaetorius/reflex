//! `reflex-voice-bench`: records the benchmark commands and measures speech
//! options on them. See crates/reflex-voice/BENCHMARK.md.
//!
//! This binary makes no network connection. It writes only to the paths the
//! caller names (audio directory, results files).

mod helper;
mod manifest;
#[cfg(feature = "moonshine")]
mod moonshine;
mod option;
#[cfg(feature = "record")]
mod record;
mod runner;
mod usage;

use option::{FakeOption, SpeechOption};
use reflex_voice::commands;
use std::path::{Path, PathBuf};
use std::time::Duration;

const USAGE: &str = "\
reflex-voice-bench: speech-to-text benchmark for Reflex

USAGE:
  reflex-voice-bench record [--out DIR] [--only c001,c002,...]
      Record the 100 commands from your microphone (needs --features record).
      DIR defaults to ~/Library/Application Support/Reflex/voice-bench.
      Resumable: commands already in DIR/manifest.jsonl are skipped.
      --only re-records the listed ids.

  reflex-voice-bench synth --out DIR [--count N] [--voice NAME] [--only ids] [--tail-ms 500] [--noise-dbfs -60]
      Make synthetic recordings with macOS `say` (smoke tests only, never the benchmark).

  reflex-voice-bench run --audio DIR --option NAME --out RESULTS.json
                         [--chunk-ms 80] [--speed 1.0] [--limit N] [--only ids]
                         [--models DIR] [--helper PATH] [--eou-debounce-ms 320]
      Play every recording in DIR through one option as if live.
      Writes RESULTS.json (summary) and RESULTS.utterances.jsonl (one line per recording).
      Options: two-model, unified, moonshine (needs --features moonshine), fake.

  reflex-voice-bench compare RESULTS.json [RESULTS.json ...]
      Print the summaries side by side.

  reflex-voice-bench commands
      Print the 100 commands with their trigger phrases.
";

struct Args(Vec<String>);

impl Args {
    fn value(&self, name: &str) -> Option<String> {
        let i = self.0.iter().position(|a| a == name)?;
        self.0.get(i + 1).cloned()
    }
    fn list(&self, name: &str) -> Vec<String> {
        self.value(name)
            .map(|v| {
                v.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    }
    fn positional(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut skip = false;
        for a in self.0.iter().skip(1) {
            if skip {
                skip = false;
                continue;
            }
            if a.starts_with("--") {
                skip = true;
                continue;
            }
            out.push(a.clone());
        }
        out
    }
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()))
}

fn models_dir(args: &Args) -> PathBuf {
    args.value("--models")
        .map(PathBuf::from)
        .or_else(|| std::env::var("REFLEX_MODELS_DIR").ok().map(PathBuf::from))
        .unwrap_or_else(|| home().join("Library/Caches/Reflex/models"))
}

/// Refuses an audio directory inside the repository, so recordings are never
/// committed by accident.
fn check_outside_repo(dir: &Path) -> Result<(), String> {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = repo.canonicalize().unwrap_or(repo);
    let mut probe = dir.to_path_buf();
    while !probe.exists() {
        match probe.parent() {
            Some(p) => probe = p.to_path_buf(),
            None => break,
        }
    }
    let probe = probe.canonicalize().unwrap_or(probe);
    if probe.starts_with(&repo) {
        return Err(format!(
            "{} is inside the repository ({}). Audio must stay outside it; choose another --out.",
            dir.display(),
            repo.display()
        ));
    }
    Ok(())
}

fn main() {
    let args = Args(std::env::args().skip(1).collect());
    let result = match args.0.first().map(String::as_str) {
        Some("record") => cmd_record(&args),
        Some("synth") => cmd_synth(&args),
        Some("run") => cmd_run(&args),
        Some("compare") => cmd_compare(&args),
        Some("commands") => {
            for c in commands::builtin() {
                println!("{}\t{}\t[trigger: {}]", c.id, c.text, c.trigger);
            }
            Ok(())
        }
        _ => {
            print!("{USAGE}");
            Ok(())
        }
    };
    if let Err(e) = result {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

#[cfg(feature = "record")]
fn cmd_record(args: &Args) -> Result<(), String> {
    let dir = args
        .value("--out")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join("Library/Application Support/Reflex/voice-bench"));
    check_outside_repo(&dir)?;
    record::record(&dir, &commands::builtin(), &args.list("--only"))
}

#[cfg(not(feature = "record"))]
fn cmd_record(_: &Args) -> Result<(), String> {
    Err("this build has no microphone support. Rebuild with: \
         cargo run --release -p reflex-voice --features record --bin reflex-voice-bench -- record"
        .into())
}

/// Synthetic speech with macOS `say`. 300 ms of silence is added before the
/// speech and `--tail-ms` (default 500 ms) after it, to look like a push-to-talk take where the key
/// goes up a moment after the last word.
fn cmd_synth(args: &Args) -> Result<(), String> {
    let dir = PathBuf::from(args.value("--out").ok_or("synth needs --out DIR")?);
    check_outside_repo(&dir)?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let voice = args.value("--voice").unwrap_or_else(|| "Samantha".into());
    let tail_ms: u32 = args
        .value("--tail-ms")
        .map(|v| v.parse().map_err(|e| format!("--tail-ms: {e}")))
        .transpose()?
        .unwrap_or(500)
        .min(10_000);
    // Optional white noise over the whole take (fixed seed), since digital
    // silence is unlike any microphone.
    let noise_dbfs: Option<f64> = args
        .value("--noise-dbfs")
        .map(|v| v.parse().map_err(|e| format!("--noise-dbfs: {e}")))
        .transpose()?;
    let all = commands::builtin();
    let only = args.list("--only");
    let picked: Vec<_> = if !only.is_empty() {
        all.iter()
            .filter(|c| only.contains(&c.id))
            .cloned()
            .collect()
    } else {
        let count: usize = args
            .value("--count")
            .and_then(|v| v.parse().ok())
            .unwrap_or(8)
            .clamp(1, 100);
        // Spread over the list so every category is touched.
        (0..count)
            .map(|i| all[i * all.len() / count].clone())
            .collect()
    };
    let mut entries = manifest::read(&dir)?;
    for c in &picked {
        let raw = dir.join(format!("{}.say.wav", c.id));
        let status = std::process::Command::new("say")
            .arg("-v")
            .arg(&voice)
            .arg("-o")
            .arg(&raw)
            .arg("--file-format=WAVE")
            .arg("--data-format=LEI16@16000")
            .arg(&c.text)
            .status()
            .map_err(|e| format!("cannot run `say`: {e}"))?;
        if !status.success() {
            return Err(format!("`say` failed for {}", c.id));
        }
        let speech = reflex_voice::audio::read_wav_16k(&raw).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(&raw);
        let mut samples = vec![0.0f32; 4_800];
        samples.extend(speech);
        samples.extend(vec![0.0f32; tail_ms as usize * 16]);
        if let Some(db) = noise_dbfs {
            // RMS of uniform noise in [-a, a] is a / sqrt(3).
            let amp = 10f64.powf(db / 20.0) * 3f64.sqrt();
            let mut seed: u64 = 0x2545_F491_4F6C_DD1D;
            for s in &mut samples {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                let u = (seed >> 11) as f64 / (1u64 << 53) as f64;
                *s += (amp * (2.0 * u - 1.0)) as f32;
            }
        }
        let file = format!("{}.wav", c.id);
        reflex_voice::audio::write_wav_16k(&dir.join(&file), &samples)
            .map_err(|e| e.to_string())?;
        manifest::upsert(
            &mut entries,
            manifest::Entry {
                id: c.id.clone(),
                file,
                text: c.text.clone(),
                trigger: c.trigger.clone(),
                source: match noise_dbfs {
                    Some(db) => format!("synthetic:say:{voice}+noise{db}dBFS"),
                    None => format!("synthetic:say:{voice}"),
                },
                duration_s: samples.len() as f64 / 16_000.0,
            },
        );
        println!("{}  {}", c.id, c.text);
    }
    manifest::write(&dir, &entries)?;
    println!(
        "{} synthetic recordings in {} (synthetic speech, smoke test only)",
        picked.len(),
        dir.display()
    );
    Ok(())
}

fn make_option(
    args: &Args,
    name: &str,
    entries: &[manifest::Entry],
) -> Result<Box<dyn SpeechOption>, String> {
    let models = models_dir(args);
    let helper_path = args
        .value("--helper")
        .or_else(|| std::env::var("REFLEX_VOICE_COREML_HELPER").ok())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(helper::DEFAULT_HELPER));
    match name {
        "two-model" => {
            let debounce = args
                .value("--eou-debounce-ms")
                .map(|v| {
                    v.parse::<u32>()
                        .map_err(|e| format!("--eou-debounce-ms: {e}"))
                })
                .transpose()?
                .unwrap_or(320);
            Ok(Box::new(helper::HelperOption::spawn(
                &helper_path,
                helper::HelperMode::TwoModel {
                    eou_dir: models.join("parakeet-eou-120m-coreml/160ms"),
                    tdt_dir: models.join("parakeet-tdt-0.6b-v2-coreml"),
                    eou_debounce_ms: debounce,
                },
            )?))
        }
        "unified" => Ok(Box::new(helper::HelperOption::spawn(
            &helper_path,
            helper::HelperMode::Unified {
                dir: models.join("parakeet-unified-en-0.6b-coreml"),
            },
        )?)),
        "moonshine" => make_moonshine(&models),
        "fake" => Ok(Box::new(FakeOption::new(
            entries.iter().map(|e| e.text.clone()).collect(),
            150,
            Duration::from_millis(20),
        ))),
        other => Err(format!(
            "unknown option {other:?}; expected two-model, unified, moonshine or fake"
        )),
    }
}

#[cfg(feature = "moonshine")]
fn make_moonshine(models: &Path) -> Result<Box<dyn SpeechOption>, String> {
    Ok(Box::new(moonshine::MoonshineStreaming::load(
        &models.join("moonshine-medium-streaming-en"),
    )?))
}

#[cfg(not(feature = "moonshine"))]
fn make_moonshine(_: &Path) -> Result<Box<dyn SpeechOption>, String> {
    Err(
        "this build has no Moonshine support. Rebuild with --features moonshine (see README.md)."
            .into(),
    )
}

fn cmd_run(args: &Args) -> Result<(), String> {
    let dir = PathBuf::from(args.value("--audio").ok_or("run needs --audio DIR")?);
    let name = args.value("--option").ok_or("run needs --option NAME")?;
    let out = PathBuf::from(args.value("--out").ok_or("run needs --out RESULTS.json")?);
    let mut entries = manifest::read(&dir)?;
    let only = args.list("--only");
    if !only.is_empty() {
        entries.retain(|e| only.contains(&e.id));
    }
    if let Some(n) = args.value("--limit").and_then(|v| v.parse::<usize>().ok()) {
        entries.truncate(n);
    }
    if entries.is_empty() {
        return Err(format!(
            "no recordings found in {}/{}",
            dir.display(),
            manifest::MANIFEST
        ));
    }
    let cfg = runner::RunConfig {
        chunk_ms: args
            .value("--chunk-ms")
            .and_then(|v| v.parse().ok())
            .unwrap_or(80),
        speed: args
            .value("--speed")
            .and_then(|v| v.parse().ok())
            .unwrap_or(1.0),
        ..runner::RunConfig::default()
    };
    eprintln!("loading option {name}...");
    let mut opt = make_option(args, &name, &entries)?;
    eprintln!("loaded in {:.0} ms: {}", opt.load_ms(), opt.detail());
    let jsonl_path = out.with_extension("utterances.jsonl");
    let mut jsonl =
        std::fs::File::create(&jsonl_path).map_err(|e| format!("{}: {e}", jsonl_path.display()))?;
    let command = std::env::args().collect::<Vec<_>>().join(" ");
    let total = entries.len();
    let mut i = 0;
    let summary = runner::run(
        opt.as_mut(),
        &dir,
        &entries,
        &cfg,
        &mut jsonl,
        &command,
        |r| {
            i += 1;
            let ms = |v: Option<f64>| v.map(|x| format!("{x:.0}")).unwrap_or_else(|| "-".into());
            eprintln!(
            "[{i}/{total}] {} wer {:.2} trig {} first-partial {} ms final {} ms | {:?} -> {:?}{}",
            r.id,
            r.wer,
            if r.trigger_match { "Y" } else { "n" },
            ms(r.first_partial_ms),
            ms(r.final_after_speech_end_ms),
            r.reference,
            r.hypothesis,
            r.error.as_ref().map(|e| format!(" ERROR {e}")).unwrap_or_default()
        );
        },
    )?;
    drop(opt);
    let json = serde_json::to_string_pretty(&summary).map_err(|e| e.to_string())?;
    std::fs::write(&out, json + "\n").map_err(|e| format!("{}: {e}", out.display()))?;
    println!("{}", runner::table(std::slice::from_ref(&summary)));
    println!(
        "summary: {}\nper utterance: {}",
        out.display(),
        jsonl_path.display()
    );
    Ok(())
}

fn cmd_compare(args: &Args) -> Result<(), String> {
    let files = args.positional();
    if files.is_empty() {
        return Err("compare needs one or more RESULTS.json files".into());
    }
    let summaries = files
        .iter()
        .map(|f| {
            let text = std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}"))?;
            serde_json::from_str::<runner::Summary>(&text).map_err(|e| format!("{f}: {e}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    println!("{}", runner::table(&summaries));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_inside_repo_is_refused() {
        let inside = Path::new(env!("CARGO_MANIFEST_DIR")).join("bench/audio");
        assert!(check_outside_repo(&inside).is_err());
        assert!(check_outside_repo(&std::env::temp_dir().join("reflex-voice-x")).is_ok());
    }

    #[test]
    fn args_parse() {
        let a = Args(
            [
                "compare",
                "a.json",
                "--x",
                "1",
                "b.json",
                "--only",
                "c001, c002",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
        );
        assert_eq!(a.positional(), vec!["a.json", "b.json"]);
        assert_eq!(a.list("--only"), vec!["c001", "c002"]);
        assert_eq!(a.value("--x").as_deref(), Some("1"));
    }
}
