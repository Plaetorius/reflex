//! `reflex-decide`: the tier 2 model files.
//!
//! - `models` lists the pinned models.
//! - `fetch` prints exactly what it would download (URL, size, SHA-256,
//!   license, destination) and refuses to download without
//!   `--yes-download`. Downloading model weights needs the human's approval
//!   (D48); the flag is that approval, typed by a person.
//! - `verify` checks local files against the pinned size and SHA-256. It
//!   reads only local files.
//!
//! Nothing prints an absolute path: the home directory is written as `~`.

use reflex_decide::bench::redact_home;
use reflex_decide::manifest::{self, ModelSpec, Standing};
use reflex_decide::{verify_model, ModelError, MANIFEST};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const USAGE: &str = "\
usage: reflex-decide <command> [options]

commands:
  models                 list the pinned tier 2 models
  fetch [<id>...|--all]  show what would be downloaded; download only with
                         --yes-download (default id: the provisional model)
  verify [<id>...|--all] check local files against the pinned size and SHA-256

options:
  --dir <path>           models directory (default: $REFLEX_MODEL_DIR, else
                         ~/Library/Caches/Reflex/models/decide)
  --yes-download         fetch only: really download. Needs the human's
                         approval: model weights are large and come from a
                         third party.
  -h, --help             this text

exit codes: 0 done, 1 failed, 2 usage error, 3 fetch refused (no --yes-download)
";

/// Exit code when `fetch` runs without `--yes-download`.
const REFUSED: u8 = 3;

/// Overrides the downloader, for tests: called as `<program> <url> <out>`.
/// Without it the downloader is `curl`.
const DOWNLOADER_ENV: &str = "REFLEX_DECIDE_DOWNLOADER";

struct Args {
    command: String,
    ids: Vec<String>,
    all: bool,
    dir: Option<PathBuf>,
    yes_download: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut it = std::env::args().skip(1);
    let command = it.next().ok_or_else(String::new)?;
    if command == "-h" || command == "--help" || command == "help" {
        return Err(String::new());
    }
    let mut a = Args {
        command,
        ids: Vec::new(),
        all: false,
        dir: None,
        yes_download: false,
    };
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--all" => a.all = true,
            "--dir" => a.dir = Some(it.next().ok_or("--dir needs a value")?.into()),
            "--yes-download" => a.yes_download = true,
            "-h" | "--help" => return Err(String::new()),
            s if s.starts_with('-') => return Err(format!("unknown option {s:?}")),
            id => a.ids.push(id.to_owned()),
        }
    }
    if a.yes_download && a.command != "fetch" {
        return Err("--yes-download goes with fetch only".into());
    }
    Ok(a)
}

fn home() -> Option<String> {
    std::env::var("HOME").ok().filter(|h| h.len() > 1)
}

fn show(path: &Path) -> String {
    redact_home(&path.to_string_lossy(), home().as_deref())
}

fn fail(e: &dyn std::fmt::Display) {
    eprintln!("error: {}", redact_home(&e.to_string(), home().as_deref()));
}

fn selected(a: &Args) -> Result<Vec<&'static ModelSpec>, String> {
    if a.all {
        return Ok(MANIFEST.iter().collect());
    }
    if a.ids.is_empty() {
        return Ok(vec![manifest::find(manifest::DEFAULT_MODEL_ID)
            .ok_or("the default model is missing from the manifest")?]);
    }
    a.ids
        .iter()
        .map(|id| {
            manifest::find(id)
                .ok_or_else(|| format!("unknown model {id:?}; run `reflex-decide models`"))
        })
        .collect()
}

fn model_dir(a: &Args) -> Result<PathBuf, String> {
    match &a.dir {
        Some(d) => Ok(manifest::expand_home(d)),
        None => manifest::model_dir()
            .ok_or_else(|| "no models directory: pass --dir or set REFLEX_MODEL_DIR".into()),
    }
}

fn standing(s: Standing) -> &'static str {
    match s {
        Standing::Provisional => "provisional default (not an H6 result)",
        Standing::Candidate => "candidate",
    }
}

fn models() -> ExitCode {
    println!("Pinned tier 2 models. Sizes and licenses are targets: not re-checked offline.\n");
    for m in MANIFEST {
        println!("{}  {}", m.id, m.name);
        println!("  standing:  {}", standing(m.standing));
        println!("  base:      {}", m.base);
        println!("  size:      {:.2} GB (target)", m.size_gb());
        println!(
            "  license:   {} (target, Hugging Face tag at survey)",
            m.license
        );
        println!("  on our set: {}", m.measured);
    }
    ExitCode::SUCCESS
}

fn print_plan(m: &ModelSpec, dest: &Path) {
    let present = match std::fs::metadata(dest) {
        Ok(meta) if meta.len() == m.size_bytes => {
            "yes, pinned size (checksum not read; run `reflex-decide verify`)"
        }
        Ok(_) => "yes, but not the pinned size: it would be downloaded again",
        Err(_) => "no",
    };
    println!("{}  {}", m.id, m.name);
    println!("  url:         {}", m.url());
    println!("  repository:  {} at revision {}", m.repo, m.revision);
    println!(
        "  size:        {} bytes, {:.2} GB (target: from an earlier copy, not re-checked)",
        m.size_bytes,
        m.size_gb()
    );
    println!("  sha256:      {}", m.sha256);
    println!(
        "  license:     {} (target: Hugging Face tag at the 2026-12-15 survey)",
        m.license
    );
    println!("  destination: {}", show(dest));
    println!("  present:     {present}");
}

fn download(m: &ModelSpec, dest: &Path) -> Result<(), String> {
    if verify_model(dest, m).is_ok() {
        println!("ok (already present and verified) {}", show(dest));
        return Ok(());
    }
    let parent = dest.parent().ok_or("destination has no parent")?;
    std::fs::create_dir_all(parent).map_err(|e| format!("creating {}: {e}", show(parent)))?;
    let part = dest.with_extension("gguf.part");
    let url = m.url();
    let status = match std::env::var_os(DOWNLOADER_ENV) {
        Some(program) => Command::new(program).arg(&url).arg(&part).status(),
        None => Command::new("curl")
            .args(["-fL", "--progress-bar", "--retry", "3", "-C", "-", "-o"])
            .arg(&part)
            .arg(&url)
            .status(),
    }
    .map_err(|e| format!("starting the downloader: {e}"))?;
    if !status.success() {
        return Err(format!("download of {} failed ({status})", m.file));
    }
    match verify_model(&part, m) {
        Ok(_) => {}
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            let e = match e {
                ModelError::NotDownloaded { .. } => "the downloader wrote no file".to_owned(),
                e => e.to_string(),
            };
            return Err(format!("{e}; the partial file was deleted"));
        }
    }
    std::fs::rename(&part, dest).map_err(|e| format!("moving into place: {e}"))?;
    println!("ok {}", show(dest));
    Ok(())
}

fn fetch(a: &Args) -> Result<ExitCode, String> {
    let specs = selected(a)?;
    let dir = model_dir(a)?;
    let total: u64 = specs.iter().map(|m| m.size_bytes).sum();
    println!(
        "{} {} file(s), {:.2} GB in all (target):\n",
        if a.yes_download {
            "Downloading"
        } else {
            "Would download"
        },
        specs.len(),
        total as f64 / 1e9
    );
    for m in &specs {
        print_plan(m, &m.path_in(&dir));
        println!();
    }
    if !a.yes_download {
        println!(
            "Not downloading. Model weights are downloaded only with the human's approval.\n\
             To download, rerun with --yes-download."
        );
        return Ok(ExitCode::from(REFUSED));
    }
    for m in &specs {
        download(m, &m.path_in(&dir))?;
    }
    Ok(ExitCode::SUCCESS)
}

fn verify(a: &Args) -> Result<ExitCode, String> {
    let specs = selected(a)?;
    let dir = model_dir(a)?;
    let mut bad = 0;
    for m in specs {
        let path = m.path_in(&dir);
        match verify_model(&path, m) {
            Ok(v) => println!(
                "ok      {}  {} bytes, sha256 matches ({:.0} ms)",
                m.id, v.bytes, v.ms
            ),
            Err(e) => {
                bad += 1;
                println!(
                    "FAILED  {}  {}",
                    m.id,
                    redact_home(&e.to_string(), home().as_deref())
                );
            }
        }
    }
    Ok(if bad == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) if e.is_empty() => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            fail(&e);
            eprintln!("\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let result = match args.command.as_str() {
        "models" => Ok(models()),
        "fetch" => fetch(&args),
        "verify" => verify(&args),
        other => {
            fail(&format!("unknown command {other:?}"));
            eprintln!("\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(code) => code,
        Err(e) => {
            fail(&e);
            ExitCode::FAILURE
        }
    }
}
