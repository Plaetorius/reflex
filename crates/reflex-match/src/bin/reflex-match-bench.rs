//! H2 harness for the matcher: runs every labeled utterance through the
//! matcher as simulated transcript events and prints the scores and the
//! tier 1 latency per partial.
//!
//! The data set is hand-written. Its numbers are not evidence about real
//! use: H2 proper needs the human's logged requests.

use reflex_decide::{FakeDecider, HashEmbedder};
use reflex_match::bench::{self, LabeledUtterance};
use reflex_match::h13;
use reflex_match::{Frames, MatchConfig, Matcher};
use reflex_store::SqliteStore;
use reflex_types::{Routine, Store, TranscriptUpdate};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Instant;

const USAGE: &str = "reflex-match-bench [options]

Options:
  --routines <json>      routine catalog (default: the crate's data/routines.json)
  --entities <json>      entity cache (default: data/entities.json)
  --utterances <jsonl>   labeled utterances (default: data/utterances.jsonl)
  --copies <n>           also load n renamed copies of every routine, to measure
                         latency with more routines (accuracy is then not meaningful)
  --no-decider           tier 1 only: no decision model, everything else escalates
  --no-frames            do not restrict the tier 2 shortlist to the verb frame
  --no-residue           let tier 2 act on requests with words its pick does not explain
  --front-expected       put the expected routine's app in front for each utterance
                         (default: no app in front, as for a typed request; the
                         matching scope then keeps only global routines and those
                         whose request names their app)
  --json <path>          write the full report as JSON
  --verbose              list every utterance that was not correct
  --help                 this text";

struct Args {
    routines: Option<PathBuf>,
    entities: Option<PathBuf>,
    utterances: Option<PathBuf>,
    copies: usize,
    decider: bool,
    frames: bool,
    residue: bool,
    json: Option<PathBuf>,
    verbose: bool,
    front_expected: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut a = Args {
        routines: None,
        entities: None,
        utterances: None,
        copies: 0,
        decider: true,
        frames: true,
        residue: true,
        json: None,
        verbose: false,
        front_expected: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().ok_or(format!("{name} needs a value"));
        match arg.as_str() {
            "--routines" => a.routines = Some(value("--routines")?.into()),
            "--entities" => a.entities = Some(value("--entities")?.into()),
            "--utterances" => a.utterances = Some(value("--utterances")?.into()),
            "--copies" => {
                a.copies = value("--copies")?
                    .parse()
                    .map_err(|e| format!("--copies: {e}"))?
            }
            "--json" => a.json = Some(value("--json")?.into()),
            "--no-decider" => a.decider = false,
            "--no-frames" => a.frames = false,
            "--no-residue" => a.residue = false,
            "--verbose" => a.verbose = true,
            "--front-expected" => a.front_expected = true,
            "--help" | "-h" => return Err(USAGE.into()),
            other => return Err(format!("unknown argument {other}\n\n{USAGE}")),
        }
    }
    Ok(a)
}

fn read(path: &Option<PathBuf>, default: &str) -> Result<String, String> {
    match path {
        Some(p) => std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display())),
        None => Ok(default.to_owned()),
    }
}

/// A copy of a routine that can never match the labeled set: a new id and
/// one extra word at the end of every trigger.
fn copy_of(r: &Routine, k: usize) -> Routine {
    let mut c = r.clone();
    c.id = format!("{}.copy{k}", r.id).into();
    c.triggers = r.triggers.iter().map(|t| format!("{t} copy{k}")).collect();
    c
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let mut routines = bench::parse_routines(&read(&args.routines, bench::ROUTINES)?)
        .map_err(|e| e.to_string())?;
    let entities = bench::parse_entities(&read(&args.entities, bench::ENTITIES)?)
        .map_err(|e| e.to_string())?;
    let labels: Vec<LabeledUtterance> =
        bench::parse_utterances(&read(&args.utterances, bench::UTTERANCES)?)
            .map_err(|e| e.to_string())?;
    let base: Vec<Routine> = routines.clone();
    for k in 1..=args.copies {
        routines.extend(base.iter().map(|r| copy_of(r, k)));
    }

    let store = Arc::new(SqliteStore::open_in_memory().map_err(|e| e.to_string())?);
    for r in &routines {
        store
            .put_routine(r)
            .map_err(|e| format!("routine {}: {e}", r.id))?;
    }
    for e in &entities {
        store.put_entity(e).map_err(|e| e.to_string())?;
    }
    let config = MatchConfig {
        restrict_to_frame: args.frames,
        residue_rule: args.residue,
        ..MatchConfig::default()
    };
    let apps = bench::installed_apps();
    let all = store.all_routines(None).map_err(|e| e.to_string())?;
    let mut matcher = Matcher::build(
        all,
        Some(store.clone()),
        Some(&apps),
        Frames::default(),
        config,
    )
    .map_err(|e| e.to_string())?;
    if args.decider {
        matcher = matcher
            .with_decider(
                Arc::new(FakeDecider::new()),
                Arc::new(HashEmbedder::default()),
            )
            .map_err(|e| e.to_string())?;
    }

    let mut runs = Vec::with_capacity(labels.len());
    let mut partial_us = Vec::new();
    let mut final_us = Vec::new();
    let mut t0: u64 = 1_765_800_000_000;
    // The app in front for an utterance: with `--front-expected`, the
    // expected routine's app; otherwise none.
    let front_for = |label: &LabeledUtterance| {
        if !args.front_expected {
            return None;
        }
        let id = label.expected.as_deref()?;
        routines
            .iter()
            .find(|r| r.id.as_str() == id)
            .and_then(|r| r.valid_for.as_ref())
            .map(|v| v.app.clone())
    };
    for label in &labels {
        matcher.set_frontmost_app(front_for(label));
        let mut decisions = Vec::new();
        for ev in bench::simulate(&label.text, t0, 40) {
            let start = Instant::now();
            let out = matcher.on_event(&ev).map_err(|e| e.to_string())?;
            let us = start.elapsed().as_secs_f64() * 1e6;
            match ev.update {
                TranscriptUpdate::Partial(_) => partial_us.push(us),
                TranscriptUpdate::Final { .. } => final_us.push(us),
                TranscriptUpdate::EndOfUtterance | TranscriptUpdate::Heard(_) => {}
            }
            decisions.extend(out);
        }
        runs.push(decisions);
        t0 += 10_000;
    }

    let report = bench::report(routines.len(), &labels, &runs, partial_us, final_us);

    // Tier 2 shortlist with and without the verb-frame restriction: what
    // the decision model picks for each utterance that expects a routine.
    let mut frame_rows = Vec::new();
    if args.decider {
        for (tag, filter) in [("all labeled", None), ("paraphrase", Some("paraphrase"))] {
            let mut n = 0;
            let (mut with, mut without) = (0, 0);
            for l in labels.iter().filter(|l| l.expected.is_some()) {
                if filter.is_some_and(|t| !l.has(t)) {
                    continue;
                }
                n += 1;
                matcher.set_frontmost_app(front_for(l));
                let want = l.expected.as_deref();
                let pick = |restrict| {
                    matcher
                        .tier2_pick(&l.text, restrict)
                        .ok()
                        .flatten()
                        .map(|(id, _)| id.to_string())
                };
                with += usize::from(pick(true).as_deref() == want);
                without += usize::from(pick(false).as_deref() == want);
            }
            frame_rows.push((tag, n, with, without));
        }
    }

    matcher.set_frontmost_app(None);
    let reqs = h13::parse(h13::TWO_CLAUSE).map_err(|e| e.to_string())?;
    let cost = h13::CostModel::default();
    let h13_runs: Vec<h13::RequestRun> = reqs
        .iter()
        .map(|r| h13::simulate(&mut matcher, r, &cost))
        .collect();
    println!(
        "reflex-match H2 harness: hand-written set, not evidence about real use.\n\
         tier 2 model: {}\n",
        if args.decider {
            "FakeDecider (keyword heuristic) with HashEmbedder shortlist"
        } else {
            "none (tier 1 only)"
        }
    );
    println!(
        "app in front: {}\n",
        if args.front_expected {
            "the expected routine's app"
        } else {
            "none"
        }
    );
    print!("{}", report.to_table());
    if !frame_rows.is_empty() {
        println!(
            "\ntier 2 pick with and without the verb-frame restriction (FakeDecider: this \
             measures the shortlist, not a model)"
        );
        for (tag, n, with, without) in &frame_rows {
            let pct = |k: usize| {
                if *n == 0 {
                    0.0
                } else {
                    100.0 * k as f64 / *n as f64
                }
            };
            println!(
                "  {tag:<12} restricted {:.1}% ({with}/{n})   unrestricted {:.1}% ({without}/{n})",
                pct(*with),
                pct(*without)
            );
        }
    }
    println!();
    print!("{}", h13::table(&h13_runs, &cost));
    if args.verbose {
        for r in &h13_runs {
            println!(
                "  {} ptc {} ms{} | afm {} ms{} | wts {} ms{}",
                r.id,
                r.prepare_then_commit.time_to_done_ms,
                if r.prepare_then_commit.correct {
                    ""
                } else {
                    " (plan differs)"
                },
                r.act_on_first_match.time_to_done_ms,
                if r.act_on_first_match.correct {
                    ""
                } else {
                    " (extra or undone steps)"
                },
                r.wait_then_start.time_to_done_ms,
                if r.wait_then_start.correct {
                    ""
                } else {
                    " (plan differs)"
                },
            );
        }
    }
    if args.verbose {
        println!("\nnot correct:");
        for f in &report.failures {
            println!(
                "  {} {:?}: expected {:?}, got {:?}, fired {:?} [{:?}] {}",
                f.id, f.text, f.expected, f.got, f.fired, f.tier, f.explanation
            );
        }
    }
    if let Some(path) = &args.json {
        let json = serde_json::to_string_pretty(&serde_json::json!({
            "h2": report,
            "h13": { "cost_model": cost, "runs": h13_runs },
        }))
        .map_err(|e| e.to_string())?;
        std::fs::write(path, json).map_err(|e| format!("{}: {e}", path.display()))?;
        println!("\nreport written to {}", path.display());
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
