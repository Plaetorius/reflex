//! Plays recordings through a speech option as if live and measures it.
//!
//! For each recording:
//!
//! 1. The WAV is read as 16 kHz mono and the energy detector
//!    ([`SpeechDetector`]) finds where speech starts and ends.
//! 2. `begin` is called (key down) and `t0` is taken.
//! 3. The audio is cut into chunks of `chunk_ms`. Chunk k is pushed at
//!    `t0 + (k + 1) * chunk_ms / speed`, the moment a live microphone would
//!    have delivered it. At `speed` 1.0 this is real time.
//! 4. After the last chunk, `end` is called (key up) and events are read until
//!    the option says it is done.
//!
//! Every event is stamped with the instant this process received it. Audio
//! second `s` corresponds to wall instant `t0 + s / speed`, so:
//!
//! - time to first partial = first non-empty partial - (t0 + speech_start / speed)
//! - time to trigger in partial = first partial containing the trigger phrase
//!   - the same speech start
//! - end of speech to final = last final - (t0 + speech_end / speed)
//! - key up to final = last final - key up (when `end` was called)
//!
//! These latencies are only meaningful at speed 1.0.

use crate::manifest::Entry;
use crate::option::{wait_for, Ev, SpeechOption, Usage};
use reflex_types::TranscriptUpdate;
use reflex_voice::audio::{read_wav_16k, SpeechBounds, SpeechDetector, SAMPLE_RATE};
use reflex_voice::score::{self, EditCounts};
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

/// How a run is paced and judged.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RunConfig {
    /// Audio chunk pushed per step, in milliseconds.
    pub chunk_ms: u32,
    /// Playback speed. 1.0 is real time; the latencies are only meaningful at 1.0.
    pub speed: f64,
    /// Speech start and end detector.
    pub detector: SpeechDetector,
    /// How long to wait after key up for the option to finish an utterance.
    #[serde(skip)]
    pub done_timeout: Duration,
}

impl Default for RunConfig {
    fn default() -> Self {
        RunConfig {
            chunk_ms: 80,
            speed: 1.0,
            detector: SpeechDetector::default(),
            done_timeout: Duration::from_secs(60),
        }
    }
}

/// A timestamped text event, milliseconds after `t0` (key down).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Timed {
    /// Milliseconds after key down.
    pub t_ms: f64,
    /// The text.
    pub text: String,
}

/// Everything measured for one recording. One line of the JSONL file.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct UtteranceResult {
    /// Command id.
    pub id: String,
    /// WAV file name.
    pub file: String,
    /// Where the audio came from (`human`, `synthetic:say:<voice>`).
    pub source: String,
    /// Reference text.
    pub reference: String,
    /// Trigger phrase.
    pub trigger: String,
    /// All finals joined with spaces.
    pub hypothesis: String,
    /// Recording length in seconds.
    pub audio_s: f64,
    /// Detected speech bounds, or `None` if no speech was found.
    pub speech: Option<SpeechBounds>,
    /// Every partial.
    pub partials: Vec<Timed>,
    /// Every end-of-utterance event, ms after key down.
    pub eou_ms: Vec<f64>,
    /// Every final.
    pub finals: Vec<Timed>,
    /// Diagnostics the option sent, each with the ms after key down it was
    /// received (`t_ms`) merged in.
    #[serde(default)]
    pub traces: Vec<serde_json::Value>,
    /// Key up, ms after key down.
    pub key_up_ms: f64,
    /// First non-empty partial minus speech start, ms.
    pub first_partial_ms: Option<f64>,
    /// First partial containing the trigger phrase minus speech start, ms.
    pub trigger_in_partial_ms: Option<f64>,
    /// Last final minus end of speech, ms.
    pub final_after_speech_end_ms: Option<f64>,
    /// Last final minus key up, ms: how long the option takes to flush once
    /// the key is released. Negative when the last final came before key up
    /// (an end-of-utterance token fired while the key was held).
    pub final_after_key_up_ms: Option<f64>,
    /// Word edits of the hypothesis against the reference.
    pub edits: EditCounts,
    /// WER of this utterance.
    pub wer: f64,
    /// The trigger phrase is in the final transcript, exactly after normalization.
    pub trigger_match: bool,
    /// Some partial contained the trigger phrase exactly.
    pub trigger_match_in_partial: bool,
    /// The whole sentence matches after normalization.
    pub sentence_match: bool,
    /// Set if the option failed on this utterance.
    pub error: Option<String>,
}

/// p50 and p95 of a latency, in ms, plus how many utterances had a value.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct Latency {
    /// Median (nearest rank).
    pub p50_ms: Option<f64>,
    /// 95th percentile (nearest rank).
    pub p95_ms: Option<f64>,
    /// Utterances that had this value.
    pub n: usize,
}

impl Latency {
    fn of(values: impl Iterator<Item = Option<f64>>) -> Latency {
        let v: Vec<f64> = values.flatten().collect();
        Latency {
            p50_ms: score::percentile(&v, 50.0),
            p95_ms: score::percentile(&v, 95.0),
            n: v.len(),
        }
    }
}

/// Per-option totals. Written as the results JSON.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Summary {
    /// Option name.
    pub option: String,
    /// Models, files and settings of the option.
    pub option_detail: String,
    /// What audio this was measured on, from the manifest `source` fields.
    pub audio_source: String,
    /// Audio directory.
    pub audio_dir: String,
    /// Utterances run.
    pub utterances: usize,
    /// Utterances where the option reported an error.
    pub errors: usize,
    /// Chunk size pushed per step, ms.
    pub chunk_ms: u32,
    /// Playback speed (1.0 = real time).
    pub speed: f64,
    /// Total word edits over all utterances.
    pub edits: EditCounts,
    /// Corpus WER: total edits / total reference words.
    pub wer: f64,
    /// Mean of per-utterance WER.
    pub mean_utterance_wer: f64,
    /// Share of utterances whose final contains the trigger phrase exactly.
    pub trigger_exact_match_rate: f64,
    /// Share of utterances where some partial contained the trigger phrase.
    pub trigger_in_partial_rate: f64,
    /// Share of utterances whose final matches the whole reference.
    pub sentence_exact_match_rate: f64,
    /// Share of utterances whose end-of-utterance event came before key up
    /// (the model's own end-of-utterance detection fired).
    #[serde(default)]
    pub eou_before_key_up_rate: f64,
    /// Share of utterances that produced more than one non-empty final
    /// (end-of-utterance fired inside the command, splitting it).
    #[serde(default)]
    pub split_rate: f64,
    /// Time to first partial, from start of speech.
    pub first_partial: Latency,
    /// Time until a partial contains the trigger phrase, from start of speech.
    pub trigger_in_partial: Latency,
    /// Time from end of speech to the last final.
    pub final_after_speech_end: Latency,
    /// Time from key up to the last final.
    pub final_after_key_up: Latency,
    /// Model load wall time, ms.
    pub load_ms: f64,
    /// Which process the usage numbers describe.
    pub usage_scope: String,
    /// Usage after loading, before the first utterance.
    pub usage_before: Option<Usage>,
    /// Usage after the last utterance.
    pub usage_after: Option<Usage>,
    /// CPU seconds (user + system) spent during the run, excluding load.
    pub cpu_s: Option<f64>,
    /// Wall seconds of the run, excluding load.
    pub wall_s: f64,
    /// cpu_s / wall_s x 100. 100 means one core busy on average.
    pub avg_cpu_percent: Option<f64>,
    /// Peak physical footprint of the model process since it started (load included), MiB.
    pub peak_footprint_mib: Option<f64>,
    /// Peak RSS of the model process since it started (load included), MiB.
    pub peak_rss_mib: Option<f64>,
    /// Run settings.
    pub config: RunConfig,
    /// The command line that produced this file.
    pub command: String,
    /// Unix time the run finished.
    pub finished_unix: u64,
}

fn ms_between(later: Instant, earlier: Instant) -> f64 {
    if later >= earlier {
        later.duration_since(earlier).as_secs_f64() * 1000.0
    } else {
        -(earlier.duration_since(later).as_secs_f64() * 1000.0)
    }
}

fn sleep_until(t: Instant) {
    let now = Instant::now();
    if t > now {
        std::thread::sleep(t - now);
    }
}

fn get_usage(
    opt: &mut dyn SpeechOption,
    rx: &std::sync::mpsc::Receiver<(Instant, Ev)>,
) -> Option<Usage> {
    if !opt.request_usage() {
        return None;
    }
    let mut ignored = Vec::new();
    match wait_for(rx, Duration::from_secs(10), &mut ignored, |e| {
        matches!(e, Ev::Usage(_))
    }) {
        Ok((_, Ev::Usage(u))) => Some(u),
        _ => None,
    }
}

/// Runs one utterance. Never fails: errors are recorded in the result.
fn run_one(
    opt: &mut dyn SpeechOption,
    rx: &std::sync::mpsc::Receiver<(Instant, Ev)>,
    dir: &Path,
    entry: &Entry,
    cfg: &RunConfig,
) -> UtteranceResult {
    let mut r = UtteranceResult {
        id: entry.id.clone(),
        file: entry.file.clone(),
        source: entry.source.clone(),
        reference: entry.text.clone(),
        trigger: entry.trigger.clone(),
        hypothesis: String::new(),
        audio_s: 0.0,
        speech: None,
        partials: Vec::new(),
        eou_ms: Vec::new(),
        finals: Vec::new(),
        traces: Vec::new(),
        key_up_ms: 0.0,
        first_partial_ms: None,
        trigger_in_partial_ms: None,
        final_after_speech_end_ms: None,
        final_after_key_up_ms: None,
        edits: EditCounts::default(),
        wer: 0.0,
        trigger_match: false,
        trigger_match_in_partial: false,
        sentence_match: false,
        error: None,
    };
    let samples = match read_wav_16k(&dir.join(&entry.file)) {
        Ok(s) => s,
        Err(e) => {
            r.error = Some(format!("cannot read {}: {e}", entry.file));
            finish_scores(&mut r);
            return r;
        }
    };
    r.audio_s = samples.len() as f64 / f64::from(SAMPLE_RATE);
    r.speech = cfg.detector.bounds(&samples);

    // Drop anything left over from a previous utterance.
    while rx.try_recv().is_ok() {}

    let mut events: Vec<(Instant, Ev)> = Vec::new();
    let chunk = (SAMPLE_RATE * cfg.chunk_ms / 1000).max(1) as usize;
    let speed = if cfg.speed > 0.0 { cfg.speed } else { 1.0 };
    let result = (|| -> Result<Instant, String> {
        opt.begin()?;
        let t0 = Instant::now();
        for (k, c) in samples.chunks(chunk).enumerate() {
            let audio_end_s = ((k * chunk + c.len()) as f64) / f64::from(SAMPLE_RATE);
            sleep_until(t0 + Duration::from_secs_f64(audio_end_s / speed));
            opt.push_audio(c)?;
            while let Ok(ev) = rx.try_recv() {
                if let Ev::Error(e) = &ev.1 {
                    return Err(e.clone());
                }
                events.push(ev);
            }
        }
        r.key_up_ms = ms_between(Instant::now(), t0);
        opt.end()?;
        wait_for(rx, cfg.done_timeout, &mut events, |e| matches!(e, Ev::Done))?;
        Ok(t0)
    })();
    let t0 = match result {
        Ok(t0) => t0,
        Err(e) => {
            r.error = Some(e);
            finish_scores(&mut r);
            return r;
        }
    };

    let speech_start = r
        .speech
        .map(|b| t0 + Duration::from_secs_f64(b.start_s / speed));
    let speech_end = r
        .speech
        .map(|b| t0 + Duration::from_secs_f64(b.end_s / speed));
    let mut last_final: Option<Instant> = None;
    let mut finals = Vec::new();
    for (t, ev) in &events {
        let t_ms = ms_between(*t, t0);
        match ev {
            Ev::Transcript(TranscriptUpdate::Partial(p)) => {
                if !p.trim().is_empty() {
                    if r.first_partial_ms.is_none() {
                        r.first_partial_ms = speech_start.map(|s| ms_between(*t, s));
                    }
                    if !r.trigger_match_in_partial && score::trigger_exact_match(&entry.trigger, p)
                    {
                        r.trigger_match_in_partial = true;
                        r.trigger_in_partial_ms = speech_start.map(|s| ms_between(*t, s));
                    }
                }
                r.partials.push(Timed {
                    t_ms,
                    text: p.clone(),
                });
            }
            Ev::Transcript(TranscriptUpdate::EndOfUtterance) => r.eou_ms.push(t_ms),
            Ev::Transcript(TranscriptUpdate::Final { text: f, .. }) => {
                last_final = Some(*t);
                if !f.trim().is_empty() {
                    finals.push(f.trim().to_string());
                }
                r.finals.push(Timed {
                    t_ms,
                    text: f.clone(),
                });
            }
            Ev::Trace(v) => {
                let mut v = v.clone();
                if let Some(o) = v.as_object_mut() {
                    o.remove("ev");
                    o.insert("t_ms".into(), serde_json::json!(t_ms));
                }
                r.traces.push(v);
            }
            _ => {}
        }
    }
    r.hypothesis = finals.join(" ");
    if let (Some(f), Some(e)) = (last_final, speech_end) {
        r.final_after_speech_end_ms = Some(ms_between(f, e));
    }
    if let Some(f) = last_final {
        r.final_after_key_up_ms = Some(ms_between(f, t0) - r.key_up_ms);
    }
    finish_scores(&mut r);
    r
}

fn finish_scores(r: &mut UtteranceResult) {
    r.edits = score::word_edits(&r.reference, &r.hypothesis);
    r.wer = r.edits.wer();
    r.trigger_match = score::trigger_exact_match(&r.trigger, &r.hypothesis);
    r.sentence_match = score::sentence_exact_match(&r.reference, &r.hypothesis);
}

/// Runs every entry through `opt`, writes one JSON line per utterance to
/// `jsonl`, and returns the summary.
pub fn run(
    opt: &mut dyn SpeechOption,
    dir: &Path,
    entries: &[Entry],
    cfg: &RunConfig,
    jsonl: &mut dyn Write,
    command: &str,
    mut progress: impl FnMut(&UtteranceResult),
) -> Result<Summary, String> {
    if entries.is_empty() {
        return Err(format!("no recordings in {}", dir.display()));
    }
    let rx = opt.events();
    let usage_before = get_usage(opt, &rx);
    let started = Instant::now();
    let mut results = Vec::with_capacity(entries.len());
    for e in entries {
        let r = run_one(opt, &rx, dir, e, cfg);
        let line = serde_json::to_string(&r).map_err(|e| e.to_string())?;
        writeln!(jsonl, "{line}").map_err(|e| e.to_string())?;
        progress(&r);
        results.push(r);
    }
    let wall_s = started.elapsed().as_secs_f64();
    let usage_after = get_usage(opt, &rx);
    Ok(summarize(
        opt,
        dir,
        &results,
        cfg,
        usage_before,
        usage_after,
        wall_s,
        command,
    ))
}

#[allow(clippy::too_many_arguments)]
fn summarize(
    opt: &dyn SpeechOption,
    dir: &Path,
    results: &[UtteranceResult],
    cfg: &RunConfig,
    usage_before: Option<Usage>,
    usage_after: Option<Usage>,
    wall_s: f64,
    command: &str,
) -> Summary {
    let n = results.len();
    let mut edits = EditCounts::default();
    for r in results {
        edits.add(&r.edits);
    }
    let rate = |f: &dyn Fn(&UtteranceResult) -> bool| {
        results.iter().filter(|r| f(r)).count() as f64 / n as f64
    };
    let mut sources: Vec<String> = results.iter().map(|r| r.source.clone()).collect();
    sources.sort();
    sources.dedup();
    let audio_source = match sources.as_slice() {
        [one] if one == "human" => "human recordings".to_string(),
        [one] if one.starts_with("synthetic") => {
            format!("{one} (synthetic speech, smoke test only)")
        }
        _ => format!("mixed: {}", sources.join(", ")),
    };
    let cpu_s = match (usage_before, usage_after) {
        (Some(b), Some(a)) => Some((a.user_s + a.sys_s) - (b.user_s + b.sys_s)),
        _ => None,
    };
    let mib = |b: u64| b as f64 / (1024.0 * 1024.0);
    Summary {
        option: opt.name().to_string(),
        option_detail: opt.detail(),
        audio_source,
        audio_dir: dir.display().to_string(),
        utterances: n,
        errors: results.iter().filter(|r| r.error.is_some()).count(),
        chunk_ms: cfg.chunk_ms,
        speed: cfg.speed,
        edits,
        wer: edits.wer(),
        mean_utterance_wer: results.iter().map(|r| r.wer).sum::<f64>() / n as f64,
        trigger_exact_match_rate: rate(&|r| r.trigger_match),
        trigger_in_partial_rate: rate(&|r| r.trigger_match_in_partial),
        sentence_exact_match_rate: rate(&|r| r.sentence_match),
        eou_before_key_up_rate: rate(&|r| r.eou_ms.first().is_some_and(|&e| e < r.key_up_ms)),
        split_rate: rate(&|r| {
            r.finals
                .iter()
                .filter(|f| !f.text.trim().is_empty())
                .count()
                > 1
        }),
        first_partial: Latency::of(results.iter().map(|r| r.first_partial_ms)),
        trigger_in_partial: Latency::of(results.iter().map(|r| r.trigger_in_partial_ms)),
        final_after_speech_end: Latency::of(results.iter().map(|r| r.final_after_speech_end_ms)),
        final_after_key_up: Latency::of(results.iter().map(|r| r.final_after_key_up_ms)),
        load_ms: opt.load_ms(),
        usage_scope: opt.usage_scope().to_string(),
        usage_before,
        usage_after,
        cpu_s,
        wall_s,
        avg_cpu_percent: cpu_s.map(|c| c / wall_s.max(1e-9) * 100.0),
        peak_footprint_mib: usage_after
            .and_then(|u| u.peak_phys_footprint_bytes)
            .map(mib),
        peak_rss_mib: usage_after.map(|u| mib(u.max_rss_bytes)),
        config: cfg.clone(),
        command: command.to_string(),
        finished_unix: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
    }
}

fn fmt_opt(v: Option<f64>, digits: usize) -> String {
    v.map(|x| format!("{x:.digits$}"))
        .unwrap_or_else(|| "-".into())
}

type Row = (&'static str, Box<dyn Fn(&Summary) -> String>);

/// A plain-text table of one or more summaries, one column per option.
pub fn table(summaries: &[Summary]) -> String {
    let rows: Vec<Row> = vec![
        ("audio", Box::new(|s| s.audio_source.clone())),
        (
            "utterances (errors)",
            Box::new(|s| format!("{} ({})", s.utterances, s.errors)),
        ),
        (
            "WER (corpus)",
            Box::new(|s| format!("{:.1}%", s.wer * 100.0)),
        ),
        (
            "WER (mean per utterance)",
            Box::new(|s| format!("{:.1}%", s.mean_utterance_wer * 100.0)),
        ),
        (
            "trigger exact match (final)",
            Box::new(|s| format!("{:.1}%", s.trigger_exact_match_rate * 100.0)),
        ),
        (
            "trigger exact match (any partial)",
            Box::new(|s| format!("{:.1}%", s.trigger_in_partial_rate * 100.0)),
        ),
        (
            "sentence exact match",
            Box::new(|s| format!("{:.1}%", s.sentence_exact_match_rate * 100.0)),
        ),
        (
            "EOU before key up",
            Box::new(|s| format!("{:.1}%", s.eou_before_key_up_rate * 100.0)),
        ),
        (
            "split into >1 final",
            Box::new(|s| format!("{:.1}%", s.split_rate * 100.0)),
        ),
        (
            "first partial p50 / p95 ms",
            Box::new(|s| {
                format!(
                    "{} / {}",
                    fmt_opt(s.first_partial.p50_ms, 0),
                    fmt_opt(s.first_partial.p95_ms, 0)
                )
            }),
        ),
        (
            "trigger in partial p50 / p95 ms",
            Box::new(|s| {
                format!(
                    "{} / {}",
                    fmt_opt(s.trigger_in_partial.p50_ms, 0),
                    fmt_opt(s.trigger_in_partial.p95_ms, 0)
                )
            }),
        ),
        (
            "speech end to final p50 / p95 ms",
            Box::new(|s| {
                format!(
                    "{} / {}",
                    fmt_opt(s.final_after_speech_end.p50_ms, 0),
                    fmt_opt(s.final_after_speech_end.p95_ms, 0)
                )
            }),
        ),
        (
            "key up to final p50 / p95 ms",
            Box::new(|s| {
                format!(
                    "{} / {}",
                    fmt_opt(s.final_after_key_up.p50_ms, 0),
                    fmt_opt(s.final_after_key_up.p95_ms, 0)
                )
            }),
        ),
        ("model load ms", Box::new(|s| format!("{:.0}", s.load_ms))),
        (
            "peak footprint MiB",
            Box::new(|s| fmt_opt(s.peak_footprint_mib, 0)),
        ),
        ("peak RSS MiB", Box::new(|s| fmt_opt(s.peak_rss_mib, 0))),
        ("CPU s (run, excl. load)", Box::new(|s| fmt_opt(s.cpu_s, 2))),
        (
            "avg CPU % (100 = 1 core)",
            Box::new(|s| fmt_opt(s.avg_cpu_percent, 1)),
        ),
        (
            "chunk ms / speed",
            Box::new(|s| format!("{} / {}", s.chunk_ms, s.speed)),
        ),
    ];
    let label_w = rows.iter().map(|(l, _)| l.len()).max().unwrap_or(0);
    let cells: Vec<Vec<String>> = summaries
        .iter()
        .map(|s| rows.iter().map(|(_, f)| f(s)).collect())
        .collect();
    let col_w: Vec<usize> = summaries
        .iter()
        .enumerate()
        .map(|(i, s)| {
            cells[i]
                .iter()
                .map(String::len)
                .chain([s.option.len()])
                .max()
                .unwrap_or(0)
        })
        .collect();
    let mut out = format!("{:label_w$}", "");
    for (i, s) in summaries.iter().enumerate() {
        out.push_str(&format!(" | {:w$}", s.option, w = col_w[i]));
    }
    out.push('\n');
    for (r, (label, _)) in rows.iter().enumerate() {
        out.push_str(&format!("{label:label_w$}"));
        for (i, c) in cells.iter().enumerate() {
            out.push_str(&format!(" | {:w$}", c[r], w = col_w[i]));
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::option::FakeOption;
    use reflex_voice::audio::write_wav_16k;

    fn tone_with_silence(speech_s: f64) -> Vec<f32> {
        let mut x = vec![0.0f32; 4_000]; // 250 ms silence
        let n = (speech_s * 16_000.0) as usize;
        x.extend((0..n).map(|i| 0.3 * (i as f32 * 0.12).sin()));
        x.extend(vec![0.0f32; 4_000]);
        x
    }

    #[test]
    fn runner_end_to_end_on_fake_option() {
        let dir = std::env::temp_dir().join(format!("reflex-voice-runner-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let entries: Vec<Entry> = [
            ("c001", "open Slack", "open Slack"),
            ("c002", "open Slack and message Jack", "open Slack"),
            ("c003", "message Jack on Slack", "message Jack on Slack"),
        ]
        .iter()
        .map(|(id, text, trig)| {
            let file = format!("{id}.wav");
            write_wav_16k(&dir.join(&file), &tone_with_silence(0.6)).unwrap();
            Entry {
                id: id.to_string(),
                file,
                text: text.to_string(),
                trigger: trig.to_string(),
                source: "synthetic:test".into(),
                duration_s: 1.1,
            }
        })
        .collect();
        // The third answer is wrong on purpose: "slag" for "slack".
        let mut fake = FakeOption::new(
            vec![
                "open slack".into(),
                "open slack and message jack".into(),
                "message jack on slag".into(),
            ],
            100,
            Duration::from_millis(5),
        );
        let cfg = RunConfig {
            speed: 8.0,
            ..RunConfig::default()
        };
        let mut jsonl = Vec::new();
        let mut seen = 0;
        let summary = run(&mut fake, &dir, &entries, &cfg, &mut jsonl, "test", |_| {
            seen += 1
        })
        .unwrap();
        assert_eq!(seen, 3);
        assert_eq!(summary.utterances, 3);
        assert_eq!(summary.errors, 0);
        // 1 substitution over 2 + 5 + 4 = 11 reference words.
        assert_eq!(summary.edits.errors(), 1);
        assert_eq!(summary.edits.reference_words, 11);
        assert!((summary.wer - 1.0 / 11.0).abs() < 1e-9);
        assert!((summary.trigger_exact_match_rate - 2.0 / 3.0).abs() < 1e-9);
        assert!((summary.sentence_exact_match_rate - 2.0 / 3.0).abs() < 1e-9);
        assert_eq!(summary.first_partial.n, 3);
        assert_eq!(summary.final_after_speech_end.n, 3);
        assert!(summary.audio_source.contains("synthetic"));
        assert!(summary.usage_after.is_some());

        // The summary and every JSONL line parse back.
        let json = serde_json::to_string_pretty(&summary).unwrap();
        let back: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(back["option"], "fake");
        let lines: Vec<UtteranceResult> = String::from_utf8(jsonl)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[2].hypothesis, "message jack on slag");
        assert!(!lines[2].trigger_match);
        assert!(lines[1].trigger_match_in_partial);
        assert!(lines[0].speech.is_some());
        assert_eq!(lines[0].eou_ms.len(), 1);
        assert!(!table(&[summary]).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn missing_file_is_recorded_not_fatal() {
        let dir = std::env::temp_dir().join(format!(
            "reflex-voice-runner-missing-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let entries = vec![Entry {
            id: "c001".into(),
            file: "nope.wav".into(),
            text: "open slack".into(),
            trigger: "open slack".into(),
            source: "human".into(),
            duration_s: 0.0,
        }];
        let mut fake = FakeOption::new(vec![], 100, Duration::ZERO);
        let mut out = Vec::new();
        let s = run(
            &mut fake,
            &dir,
            &entries,
            &RunConfig::default(),
            &mut out,
            "t",
            |_| {},
        )
        .unwrap();
        assert_eq!(s.errors, 1);
        assert_eq!(s.wer, 1.0);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
