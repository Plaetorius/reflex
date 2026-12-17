//! `reflex-bench`: the Reflex benchmark command.
//!
//! ```text
//! reflex-bench suite         [--tasks FILE] [--runs N] [--out LOG] [--tier t1|t3]
//!                            [--delay-ms MS] [--check-timeout-ms MS]
//!                            [--synthetic-rtt-ms MS] [--synthetic-model-ms MS]
//!                            [--ttd-source auto|executor|runner] [--json]
//! reflex-bench summarize     LOG... [--ttd-source auto|executor|runner] [--json]
//! reflex-bench confirmations LOG... [--json]
//! reflex-bench reaction      [--clicks N] [--duration-ms MS] [--seed S] [--delays 0,20]
//!                            [--modes direct,t3-text,t3-realtime] [--out LOG] [--json]
//! reflex-bench inject        [--tasks FILE] [--failures N] [--fault drop|late:MS]
//!                            [--check-timeout-ms MS] [--out LOG] [--json]
//! reflex-bench replay        LOG --task NAME [--run N]
//! reflex-bench h13           [--requests FILE] [--runs N] [--limit N] [--cold-launch-ms MS]
//!                            [--connection-ms MS] [--delay-ms MS] [--partial-latency-ms MS]
//!                            [--eou-delay-ms MS] [--scale F] [--out LOG] [--json]
//! reflex-bench routes        [--rounds N] [--link-ms MS] [--keyboard-ms MS] [--out LOG] [--json]
//! reflex-bench results       [--out DIR] [--runs N] [--delay-ms MS] [--failures N]
//!                            [--late-ms MS] [--tasks FILE] [--utterances FILE]
//!                            [--machine LABEL] [--require-idle] [--json]
//! reflex-bench compare       A.json B.json [--json]
//! reflex-bench compare plan  [compare options]
//! reflex-bench compare run   --agent reflex|external | --agents reflex,external --repeats N --budget-usd X
//!                            --check-cmd "<cmd> {app} {predicate}" [--external-cmd "<cmd> {request}"]
//!                            [--external-cost-usd X | --cost-unknown] [--only IDS] [--difficulty N]
//!                            [--run-dir DIR] [--resume] --i-am-at-the-keyboard
//! reflex-bench compare check-tasks --tasks FILE --check-cmd CMD --i-am-at-the-keyboard
//! reflex-bench compare tidy  --i-am-at-the-keyboard
//! reflex-bench compare rerun RUN_DIR --failed|--only IDS [--agent ...] --i-am-at-the-keyboard
//! reflex-bench compare report RUN_DIR|A.json [RUN_DIR|B.json] [--out FILE]
//! reflex-bench compare audit RUN_DIR [RUN_DIR] | triage RUN_DIR [RUN_DIR] | diff RUN_DIR RUN_DIR | flaky RUN_DIR...
//! reflex-bench compare export-cases RUN_DIR --out DIR
//! reflex-bench voice | real-use | real-apps | tier2 | tier3 | freefall
//! ```
//!
//! `results` is the command that produces the measured numbers for the
//! docs: it writes `results.json`, `results.md` and the raw logs into one
//! directory. The last line lists benchmarks that are specified but not
//! built; each says what it needs and exits with status 3.
//!
//! Exit status: 0 on success; 1 when a missed irreversible action or a
//! retried irreversible step was found, or when `routes` does not end with
//! the faster route first, or when `results` finds a run that reported
//! success with its goal not true after an injected fault; 2 on a usage or
//! I/O error; 3 for a benchmark that is specified but not built; 4 when
//! `results --require-idle` finds the machine busy.
//!
//! Every target is the headless fixture model, in memory.

use reflex_bench::compare;
use reflex_bench::confirm;
use reflex_bench::cost::CostModel;
use reflex_bench::fixture::FixtureTarget;
use reflex_bench::h13::{self, H13Config, H13File, Timing};
use reflex_bench::inject::{self, InjectConfig};
use reflex_bench::learn;
use reflex_bench::log::shown_path;
use reflex_bench::measure::{self, MeasureConfig};
use reflex_bench::pending;
use reflex_bench::reaction::{self, ReactionConfig, ReactionMode};
use reflex_bench::results::{self, Results};
use reflex_bench::sinks::Fault;
use reflex_bench::suite::{self, ScriptedTier3, SuiteConfig};
use reflex_bench::summarize;
use reflex_bench::task::{Task, TaskFile};
use reflex_bench::{read_logs, JsonlRecorder};
use reflex_types::{PlanBackend, Rung, StepAction, Tier};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

const USAGE: &str = "usage: reflex-bench <results|compare|suite|summarize|confirmations|reaction|inject|replay|h13|routes> [options]
  results       [--out DIR] [--runs N] [--delay-ms MS] [--failures N] [--late-ms MS]
                [--tasks FILE] [--utterances FILE] [--machine LABEL] [--require-idle] [--json]
                every offline benchmark; writes results.json, results.md and raw logs to DIR;
                --require-idle refuses to start on a busy machine (status 4)
  compare       A.json B.json [--json]
  compare plan  [--tasks FILE] [--agent reflex|external] [--repeats N] [--budget-usd X]
                [--external-cmd CMD] [--check-cmd CMD] [--allow-outside-d29] ...
                prints what `compare run` would do; runs nothing
  compare run   --agent reflex|external --repeats N --budget-usd X --check-cmd CMD
                (or --agents reflex,external: both, task by task, who goes first
                alternating, one shared budget, two run directories)
                [--external-cmd CMD] [--external-cost-usd X | --cost-unknown]
                [--reflex-bin PATH] [--timeout-s S] [--poll-ms MS] [--settle-ms MS] [--tasks FILE]
                [--label TEXT] [--machine LABEL] [--allow-outside-d29] [--require-idle] [--out FILE]
                [--only ID,ID] [--difficulty 1-4] [--run-dir DIR] [--resume] [--models LIST]
                [--external-commit SHA] [--snapshot-cmd CMD] [--reflex-log-dir DIR]
                [--external-log-glob GLOB] [--reflex-args ARGS] [--check-timeout-s S]
                [--external-reset-cmd CMD] [--keep-model-output]
                --i-am-at-the-keyboard
                drives REAL apps through other programs; refuses without the last flag.
                --check-cmd: a template with {app} and {predicate}, exit 0 = holds, 1 = not;
                --external-cmd: a template with {request}; --snapshot-cmd: with {app}.
                No shell is involved. Writes a run directory (default under target/).
                Before every task run: the baseline (bench TextEdit documents closed
                unsaved, Safari and System Settings quit, Finder windows closed, the
                bench folder emptied but Bench vault, Finder in front); at the end: tidy.
  compare check-tasks --tasks FILE --check-cmd CMD [--only ID,ID] [--out FILE] --i-am-at-the-keyboard
                setup and one check reading per task, no agent: lists checks already
                true, unknown or failing (exit 1 if any)
  compare tidy --i-am-at-the-keyboard
                the baseline once, and Notes and Calendar hidden; never quits Notes,
                Calendar or Obsidian; documents not the bench's are left open and counted
  compare rerun RUN_DIR --failed|--only ID,ID [--agent ...] [--run-dir DIR] --i-am-at-the-keyboard
  compare report RUN_DIR|A.json [RUN_DIR|B.json] [--out FILE]
  compare audit RUN_DIR [RUN_DIR] exit 1 on any problem; with two, also the
                task runs whose start fingerprints differ
  compare triage RUN_DIR [RUN_DIR] [--show-model-output]
                with runs kept by --keep-model-output, classifies the runs that
                proposed no action; the model's text only with --show-model-output
  compare diff RUN_DIR RUN_DIR
  compare flaky RUN_DIR RUN_DIR...
                per task and agent, pass/fail across the run directories, flips first
  compare export-cases RUN_DIR --out DIR
  voice | real-use | real-apps | tier2 | tier3 | freefall
                specified, not built: says what each needs and exits with status 3
  suite         [--tasks FILE] [--runs N] [--out LOG] [--tier t1|t3] [--delay-ms MS]
                [--check-timeout-ms MS] [--synthetic-rtt-ms MS] [--synthetic-model-ms MS]
                [--ttd-source auto|executor|runner] [--json]
  summarize     LOG... [--ttd-source auto|executor|runner] [--json]
  confirmations LOG... [--json]
  reaction      [--clicks N] [--duration-ms MS] [--seed S] [--delays 0,20]
                [--modes direct,t3-text,t3-realtime] [--out LOG] [--json]
  inject        [--tasks FILE] [--failures N] [--fault drop|late:MS] [--check-timeout-ms MS]
                [--out LOG] [--json]
  replay        LOG --task NAME [--run N]
  h13           [--requests FILE] [--runs N] [--limit N] [--cold-launch-ms MS] [--connection-ms MS]
                [--delay-ms MS] [--partial-latency-ms MS] [--eou-delay-ms MS] [--scale F]
                [--out LOG] [--json]
  routes        [--rounds N] [--link-ms MS] [--keyboard-ms MS] [--out LOG] [--json]
Every target is the headless fixture model (in memory). Without --tasks the built-in
fixture task file is used. Without --out logs go to the system temp directory.";

/// Parsed command line: positional arguments and `--key value` options.
struct Args {
    positional: Vec<String>,
    options: Vec<(String, Option<String>)>,
}

const FLAGS: &[&str] = &[
    "json",
    "require-idle",
    "i-am-at-the-keyboard",
    "cost-unknown",
    "allow-outside-d29",
    "resume",
    "failed",
];

impl Args {
    fn parse(raw: impl Iterator<Item = String>) -> Result<Args, String> {
        let mut positional = Vec::new();
        let mut options = Vec::new();
        let mut raw = raw.peekable();
        while let Some(a) = raw.next() {
            if let Some(key) = a.strip_prefix("--") {
                if FLAGS.contains(&key) {
                    options.push((key.to_owned(), None));
                } else {
                    let v = raw.next().ok_or_else(|| format!("--{key} needs a value"))?;
                    options.push((key.to_owned(), Some(v)));
                }
            } else {
                positional.push(a);
            }
        }
        Ok(Args {
            positional,
            options,
        })
    }

    fn flag(&self, key: &str) -> bool {
        self.options.iter().any(|(k, _)| k == key)
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.options
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .and_then(|(_, v)| v.as_deref())
    }

    fn num<T: std::str::FromStr>(&self, key: &str, default: T) -> Result<T, String> {
        match self.get(key) {
            None => Ok(default),
            Some(v) => v
                .parse()
                .map_err(|_| format!("--{key}: {v:?} is not a number")),
        }
    }

    fn ms(&self, key: &str, default: u64) -> Result<Duration, String> {
        self.num(key, default).map(Duration::from_millis)
    }

    fn check(&self, allowed: &[&str]) -> Result<(), String> {
        for (k, _) in &self.options {
            if !allowed.contains(&k.as_str()) {
                return Err(format!("unknown option --{k}"));
            }
        }
        Ok(())
    }
}

fn out_path(args: &Args, command: &str) -> PathBuf {
    match args.get("out") {
        Some(p) => PathBuf::from(p),
        None => std::env::temp_dir()
            .join("reflex-bench")
            .join(format!("{command}-{}.jsonl", reflex_types::now_unix_ms())),
    }
}

fn tasks(args: &Args) -> Result<Vec<Task>, String> {
    match args.get("tasks") {
        Some(p) => TaskFile::load(std::path::Path::new(p))
            .map(|f| f.tasks)
            .map_err(|e| e.to_string()),
        None => Ok(TaskFile::fixture().tasks),
    }
}

fn open_out(path: &PathBuf) -> Result<Arc<JsonlRecorder>, String> {
    JsonlRecorder::open_keeping(path)
        .map(Arc::new)
        .map_err(|e| format!("{}: {e}", shown_path(path)))
}

fn json<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

const SYNTHETIC_NOTE: &str = "Tier 3 runs use ScriptedProvider: their network (transport), model \
(inference) and connection times are synthetic and are not measurements of any real provider. \
Only the client-side clocks (observation, dispatch, feedback) are measured.";

fn cmd_suite(args: &Args) -> Result<ExitCode, String> {
    args.check(&[
        "tasks",
        "runs",
        "out",
        "tier",
        "delay-ms",
        "check-timeout-ms",
        "synthetic-rtt-ms",
        "synthetic-model-ms",
        "ttd-source",
        "json",
    ])?;
    let source = args
        .get("ttd-source")
        .unwrap_or("auto")
        .parse()
        .map_err(|e| format!("--ttd-source: {e}"))?;
    let tasks = tasks(args)?;
    let tiers = match args.get("tier") {
        None => None,
        Some("t1") => Some(vec![Tier::Reflex]),
        Some("t3") => Some(vec![Tier::Plan]),
        Some(o) => return Err(format!("--tier: {o:?} is not t1 or t3")),
    };
    let config = SuiteConfig {
        runs: args.num("runs", 5)?,
        check_timeout: args.ms("check-timeout-ms", 2000)?,
        tiers,
        synthetic_rtt: args.ms("synthetic-rtt-ms", 0)?,
        synthetic_model: args.ms("synthetic-model-ms", 0)?,
        ..SuiteConfig::default()
    };
    let target = FixtureTarget::new(args.ms("delay-ms", 0)?);
    let path = out_path(args, "suite");
    let out = open_out(&path)?;
    let report = suite::run_suite(&target, &tasks, &config, &out);
    let log = out.kept();
    let summary = summarize::summarize_with(&log, source);
    let conf = confirm::confirmations(&log);
    if args.flag("json") {
        println!(
            "{}",
            json(&serde_json::json!({
                "log": shown_path(&path),
                "target": report.target,
                "synthetic_note": SYNTHETIC_NOTE,
                "errors": report.errors,
                "summary": summary,
                "confirmations": conf,
            }))
        );
    } else {
        println!("log: {}", shown_path(&path));
        println!(
            "target: {} (headless fixture model: app_response is the model's configured delay, not a real app's)",
            report.target
        );
        println!(
            "{} task(s), {} run(s) per task per tier/backend, {} run line(s)",
            tasks.len(),
            config.runs,
            report.runs.len()
        );
        println!("{SYNTHETIC_NOTE}");
        for e in &report.errors {
            println!("ERROR: {e}");
        }
        println!();
        print!("{}", summarize::render(&summary));
        println!();
        print!("{}", confirm::render(&conf));
    }
    if out.errors() > 0 {
        eprintln!("{} line(s) could not be written", out.errors());
    }
    let bad = conf.total.missed_irreversible > 0 || conf.total.irreversible_retried > 0;
    Ok(if bad || !report.errors.is_empty() {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

fn load(args: &Args) -> Result<reflex_bench::LoadedLog, String> {
    if args.positional.is_empty() {
        return Err("give at least one log file".into());
    }
    let log = read_logs(&args.positional).map_err(|e| e.to_string())?;
    if let Some(note) = log.corrupt_note() {
        eprintln!("{note}");
    }
    Ok(log)
}

fn cmd_summarize(args: &Args) -> Result<ExitCode, String> {
    args.check(&["json", "ttd-source"])?;
    let source = args
        .get("ttd-source")
        .unwrap_or("auto")
        .parse()
        .map_err(|e| format!("--ttd-source: {e}"))?;
    let log = load(args)?;
    let s = summarize::summarize_with(&log, source);
    if args.flag("json") {
        println!("{}", json(&s));
    } else {
        print!("{}", summarize::render(&s));
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_confirmations(args: &Args) -> Result<ExitCode, String> {
    args.check(&["json"])?;
    let log = load(args)?;
    let c = confirm::confirmations(&log);
    if args.flag("json") {
        println!("{}", json(&c));
    } else {
        print!("{}", confirm::render(&c));
    }
    let bad = c.total.missed_irreversible > 0 || c.total.irreversible_retried > 0;
    Ok(if bad {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

fn cmd_reaction(args: &Args) -> Result<ExitCode, String> {
    args.check(&[
        "clicks",
        "duration-ms",
        "seed",
        "delays",
        "modes",
        "out",
        "check-timeout-ms",
        "json",
    ])?;
    let seed: u64 = args.num("seed", 7)?;
    let delays: Vec<u64> = args
        .get("delays")
        .unwrap_or("0")
        .split(',')
        .map(|d| d.trim().parse().map_err(|_| format!("--delays: {d:?}")))
        .collect::<Result<_, _>>()?;
    let modes: Vec<ReactionMode> = args
        .get("modes")
        .unwrap_or("direct,t3-text,t3-realtime")
        .split(',')
        .map(|m| match m.trim() {
            "direct" => Ok(ReactionMode::Direct),
            "t3-text" => Ok(ReactionMode::Planner(PlanBackend::Text)),
            "t3-realtime" => Ok(ReactionMode::Planner(PlanBackend::Realtime)),
            o => Err(format!("--modes: unknown mode {o:?}")),
        })
        .collect::<Result<_, _>>()?;
    let duration = match args.get("duration-ms") {
        Some(_) => Some(args.ms("duration-ms", 0)?),
        None => None,
    };
    let path = out_path(args, "reaction");
    let out = open_out(&path)?;
    let mut results = Vec::new();
    for &delay_ms in &delays {
        for &mode in &modes {
            let config = ReactionConfig {
                clicks: args.num("clicks", 100)?,
                duration,
                seed,
                response_delay: Duration::from_millis(delay_ms),
                check_timeout: args.ms("check-timeout-ms", 2000)?,
                ..ReactionConfig::default()
            };
            let target = FixtureTarget::new(config.response_delay);
            let task = reaction_task(seed);
            let env = reflex_bench::target::Target::prepare(&target, &task)?;
            let mut t3 = match mode {
                ReactionMode::Direct => None,
                ReactionMode::Planner(b) => Some(ScriptedTier3::connect(
                    b,
                    format!("reaction-{}-{}", mode.name(), reflex_types::now_unix_ms()),
                    Duration::ZERO,
                    Duration::ZERO,
                )?),
            };
            results.push(reaction::run_reaction(
                &env,
                mode,
                &config,
                &out,
                t3.as_mut(),
            )?);
        }
    }
    if args.flag("json") {
        println!(
            "{}",
            json(&serde_json::json!({"log": shown_path(&path), "results": results}))
        );
    } else {
        println!("log: {}", shown_path(&path));
        print!("{}", reaction::render(&results));
    }
    Ok(ExitCode::SUCCESS)
}

/// A task that only seeds the reaction grid, for preparing a world.
fn reaction_task(seed: u64) -> Task {
    Task {
        name: "reaction".into(),
        app: fixture_app::APP_ID.into(),
        request: "click the target".into(),
        tiers: vec![Tier::Reflex],
        slots: Default::default(),
        setup: vec![StepAction::Open(format!(
            "{}://reaction?seed={seed}",
            fixture_app::URL_SCHEME
        ))],
        options: Default::default(),
        steps: Vec::new(),
        routes: Vec::new(),
        goal: "exists(id=reaction)".into(),
        verb: None,
        compound: false,
    }
}

fn cmd_inject(args: &Args) -> Result<ExitCode, String> {
    args.check(&[
        "tasks",
        "failures",
        "fault",
        "check-timeout-ms",
        "out",
        "json",
    ])?;
    let tasks = tasks(args)?;
    let fault = match args.get("fault").unwrap_or("drop") {
        "drop" => Fault::Drop,
        f => match f.strip_prefix("late:").and_then(|ms| ms.parse().ok()) {
            Some(ms) => Fault::Late(Duration::from_millis(ms)),
            None => return Err(format!("--fault: {f:?} is not drop or late:MS")),
        },
    };
    let config = InjectConfig {
        failures: args.num("failures", 50)?,
        fault,
        check_timeout: args.ms("check-timeout-ms", 200)?,
        ..InjectConfig::default()
    };
    let target = FixtureTarget::default();
    let path = out_path(args, "inject");
    let out = open_out(&path)?;
    let report = inject::run_injection(&target, &tasks, &config, &out)?;
    // Confirm D17 from the records themselves, not from the runner's rows.
    let from_records = out
        .kept()
        .actions()
        .filter(|a| a.irreversible == Some(true) && a.record.retries > 0)
        .count();
    if args.flag("json") {
        println!(
            "{}",
            json(&serde_json::json!({
                "log": shown_path(&path),
                "report": report,
                "irreversible_retried_in_records": from_records,
            }))
        );
    } else {
        println!("log: {}", shown_path(&path));
        println!(
            "target: {} (headless fixture model)",
            reflex_bench::target::Target::describe(&target)
        );
        print!("{}", inject::render(&report));
        println!(
            "From the log records: {from_records} record(s) of a step labeled irreversible with retries > 0."
        );
    }
    Ok(if from_records > 0 || report.irreversible_retried > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

fn cmd_replay(args: &Args) -> Result<ExitCode, String> {
    args.check(&["task", "run"])?;
    let task = args.get("task").ok_or("--task is required")?;
    let run = match args.get("run") {
        Some(_) => Some(args.num("run", 0)?),
        None => None,
    };
    let log = load(args)?;
    match reflex_bench::replay::replay(&log, task, run) {
        Some(t) => {
            print!("{t}");
            Ok(ExitCode::SUCCESS)
        }
        None => Err(format!("no action of task {task:?} in the log")),
    }
}

fn cmd_h13(args: &Args) -> Result<ExitCode, String> {
    args.check(&[
        "requests",
        "runs",
        "limit",
        "cold-launch-ms",
        "connection-ms",
        "delay-ms",
        "partial-latency-ms",
        "eou-delay-ms",
        "scale",
        "out",
        "json",
    ])?;
    let file = match args.get("requests") {
        Some(p) => {
            let text = std::fs::read_to_string(p)
                .map_err(|e| format!("{}: {e}", shown_path(std::path::Path::new(p))))?;
            H13File::parse(&text)?
        }
        None => H13File::builtin(),
    };
    let limit: usize = args.num("limit", file.requests.len())?;
    let requests = &file.requests[..limit.min(file.requests.len())];
    let defaults = H13Config::default();
    let config = H13Config {
        cost: CostModel {
            cold_launch: args.ms("cold-launch-ms", 800)?,
            connection: args.ms("connection-ms", 300)?,
            per_rung: Default::default(),
        },
        timing: Timing {
            partial_latency: args.ms("partial-latency-ms", 150)?,
            eou_delay: args.ms("eou-delay-ms", 300)?,
            scale: args.num("scale", 1.0)?,
        },
        response_delay: args.ms("delay-ms", 30)?,
        runs: args.num("runs", 1)?,
        ..defaults
    };
    let path = out_path(args, "h13");
    let out = open_out(&path)?;
    let report = h13::run_h13(requests, &config, &out)?;
    if args.flag("json") {
        println!(
            "{}",
            json(&serde_json::json!({"log": shown_path(&path), "report": report}))
        );
    } else {
        println!("log: {}", shown_path(&path));
        print!("{}", h13::render(&report));
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_routes(args: &Args) -> Result<ExitCode, String> {
    args.check(&["rounds", "link-ms", "keyboard-ms", "out", "json"])?;
    let mut cost = learn::default_cost();
    cost.per_rung.insert(Rung::Link, args.ms("link-ms", 60)?);
    cost.per_rung
        .insert(Rung::Keyboard, args.ms("keyboard-ms", 5)?);
    let path = out_path(args, "routes");
    let out = open_out(&path)?;
    let report = learn::run_learning(args.num("rounds", 10)?, &cost, &out)?;
    if args.flag("json") {
        println!(
            "{}",
            json(&serde_json::json!({"log": shown_path(&path), "report": report}))
        );
    } else {
        println!("log: {}", shown_path(&path));
        print!("{}", learn::render(&report));
    }
    Ok(if report.faster_first {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

/// The command line as recorded in the results: the program name and every
/// option except `--out`, whose value is a local path.
fn command_line(command: &str, args: &Args) -> String {
    let mut s = format!("reflex-bench {command}");
    for (k, v) in &args.options {
        if k == "out" {
            continue;
        }
        s.push_str(&format!(" --{k}"));
        if let Some(v) = v {
            // A file argument is shown as the path relative to the working
            // directory, never absolute.
            s.push(' ');
            s.push_str(&shown_path(std::path::Path::new(v)));
        }
    }
    s
}

fn cmd_results(args: &Args) -> Result<ExitCode, String> {
    args.check(&[
        "out",
        "runs",
        "delay-ms",
        "failures",
        "tasks",
        "utterances",
        "machine",
        "late-ms",
        "require-idle",
        "json",
    ])?;
    let require_idle = args.flag("require-idle");
    if require_idle {
        if let Err(why) = measure::check_idle() {
            eprintln!("reflex-bench results: refused, the machine is {why}");
            return Ok(ExitCode::from(EXIT_BUSY));
        }
    }
    let out = match args.get("out") {
        Some(p) => PathBuf::from(p),
        None => std::env::temp_dir()
            .join("reflex-bench")
            .join(format!("results-{}", reflex_types::now_unix_ms())),
    };
    let mut config = MeasureConfig::new(out.clone());
    config.command = command_line("results", args);
    if let Some(p) = args.get("tasks") {
        config.tasks = tasks(args)?;
        config.tasks_name = shown_path(std::path::Path::new(p));
    }
    if let Some(p) = args.get("utterances") {
        let path = std::path::Path::new(p);
        let text =
            std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", shown_path(path)))?;
        config.utterances = Some((text, shown_path(path)));
    }
    config.runs = args.num("runs", config.runs)?;
    config.response_delay = args.ms("delay-ms", 0)?;
    config.failures = args.num("failures", config.failures)?;
    config.late_ms = args.num("late-ms", config.late_ms)?;
    config.machine_label = args.get("machine").map(str::to_owned);
    let results = measure::run(&config)?;
    if args.flag("json") {
        println!("{}", json(&results));
    } else {
        print!("{}", results.to_markdown());
        println!(
            "\nwritten: {}/{{{}, {}, suite.jsonl, inject.jsonl, inject-late.jsonl}}",
            shown_path(&out),
            results::JSON_FILE,
            results::MARKDOWN_FILE
        );
    }
    let suite_bad = results
        .metric("suite", "missed_irreversible")
        .and_then(|m| m.value)
        .is_some_and(|v| v > 0.0)
        || results
            .metric("inject", "irreversible_retried")
            .and_then(|m| m.value)
            .is_some_and(|v| v > 0.0);
    let wrong_end = ["inject", "inject.late"].iter().any(|s| {
        results
            .metric(s, "wrong_end_reported_success")
            .and_then(|m| m.value)
            .is_some_and(|v| v > 0.0)
    });
    if wrong_end {
        eprintln!("a run reported success with its goal not true after an injected fault");
    }
    Ok(if suite_bad || wrong_end || !results.errors.is_empty() {
        ExitCode::from(1)
    } else if require_idle && !results.load.latency_quotable {
        eprintln!(
            "the machine became busy during the run ({}): latencies are marked not quotable",
            results.load.reason
        );
        ExitCode::from(EXIT_BUSY)
    } else {
        ExitCode::SUCCESS
    })
}

/// Exit status of `results --require-idle` on a busy machine.
const EXIT_BUSY: u8 = 4;

fn cmd_compare(args: &Args, raw: &[String]) -> Result<ExitCode, String> {
    if let Some(sub) = args.positional.first().map(String::as_str) {
        if COMPARE_SUBCOMMANDS.contains(&sub) {
            let opts = compare::cli::Opts::parse(raw.iter().skip(2).cloned())?;
            return cmd_compare_sub(sub, &opts);
        }
    }
    args.check(&["json"])?;
    let [a, b] = args.positional.as_slice() else {
        return Err("compare takes two results files".into());
    };
    let ra = Results::load(std::path::Path::new(a))?;
    let rb = Results::load(std::path::Path::new(b))?;
    let c = results::compare(&ra, &rb);
    if args.flag("json") {
        println!("{}", json(&c));
    } else {
        print!(
            "{}",
            c.to_markdown(
                &shown_path(std::path::Path::new(a)),
                &shown_path(std::path::Path::new(b))
            )
        );
    }
    Ok(ExitCode::SUCCESS)
}

const COMPARE_SUBCOMMANDS: &[&str] = &[
    "plan",
    "check-tasks",
    "tidy",
    "run",
    "rerun",
    "report",
    "audit",
    "triage",
    "flaky",
    "diff",
    "export-cases",
];

fn cmd_compare_sub(sub: &str, o: &compare::cli::Opts) -> Result<ExitCode, String> {
    use compare::cli;
    use compare::rundir::{self, Loaded};
    let paths = || -> Vec<PathBuf> { o.positional.iter().map(PathBuf::from).collect() };
    match sub {
        "plan" => {
            let s = cli::setup(o)?;
            s.config.selected(&s.file)?;
            print!("{}", compare::run::plan(&s.file, &s.config));
            if let Some(why) = s.config.refusal() {
                println!("`compare run` with these options would refuse: {why}");
            }
            Ok(ExitCode::SUCCESS)
        }
        "run" => compare_run(o, None),
        "check-tasks" => compare_check_tasks(o),
        "tidy" => compare_tidy(o),
        "rerun" => {
            let [dir] = o.positional.as_slice() else {
                return Err("compare rerun takes one run directory".into());
            };
            let parent = Loaded::read(std::path::Path::new(dir))?;
            let extra = compare::cli::Opts {
                positional: Vec::new(),
                options: o.options.clone(),
            };
            let opts = cli::rerun_opts(&parent, o.flag("failed"), &extra)?;
            println!(
                "rerun of {}: {}",
                parent.name(),
                opts.get("only").unwrap_or("")
            );
            compare_run(&opts, Some(parent.name()))
        }
        "report" => {
            o.check(&["out"])?;
            let p = paths();
            if p.is_empty() || p.len() > 2 {
                return Err(
                    "compare report takes one or two run directories or results files".into(),
                );
            }
            let md = cli::report(&p)?;
            match o.get("out") {
                Some(f) => {
                    let path = std::path::Path::new(f);
                    std::fs::write(path, &md).map_err(|e| format!("{}: {e}", shown_path(path)))?;
                    println!("written: {}", shown_path(path));
                }
                None => print!("{md}"),
            }
            Ok(ExitCode::SUCCESS)
        }
        "audit" => {
            o.check(&[])?;
            let p = paths();
            if p.is_empty() || p.len() > 2 {
                return Err("compare audit takes one or two run directories".into());
            }
            let mut bad = false;
            for dir in &p {
                let problems = rundir::audit(dir);
                if problems.is_empty() {
                    println!("{}: sound", shown_path(dir));
                } else {
                    bad = true;
                    for x in &problems {
                        println!("problem in {}: {x}", shown_path(dir));
                    }
                }
            }
            if let [a, b] = p.as_slice() {
                let (a, b) = (Loaded::read(a)?, Loaded::read(b)?);
                let diffs = rundir::start_differences(&a, &b);
                if diffs.is_empty() {
                    println!("both agents started every task they share from the same fingerprint");
                } else {
                    bad = true;
                    for x in &diffs {
                        println!("start differs: {x}");
                    }
                }
            }
            Ok(if bad {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            })
        }
        "triage" => {
            o.check(&["show-model-output"])?;
            let p = paths();
            if p.is_empty() || p.len() > 2 {
                return Err("compare triage takes one or two run directories".into());
            }
            let a = Loaded::read(&p[0])?;
            let b = p.get(1).map(|x| Loaded::read(x)).transpose()?;
            print!(
                "{}",
                rundir::triage_with(&a, b.as_ref(), o.flag("show-model-output"))
            );
            Ok(ExitCode::SUCCESS)
        }
        "flaky" => {
            o.check(&[])?;
            if o.positional.len() < 2 {
                return Err("compare flaky takes two or more run directories".into());
            }
            let dirs = o
                .positional
                .iter()
                .map(|p| Loaded::read(std::path::Path::new(p)))
                .collect::<Result<Vec<_>, _>>()?;
            print!("{}", rundir::flaky(&dirs));
            Ok(ExitCode::SUCCESS)
        }
        "diff" => {
            o.check(&[])?;
            let [a, b] = o.positional.as_slice() else {
                return Err("compare diff takes two run directories".into());
            };
            let a = Loaded::read(std::path::Path::new(a))?;
            let b = Loaded::read(std::path::Path::new(b))?;
            print!("{}", rundir::diff(&a, &b));
            Ok(ExitCode::SUCCESS)
        }
        "export-cases" => {
            o.check(&["out"])?;
            let [dir] = o.positional.as_slice() else {
                return Err("compare export-cases takes one run directory".into());
            };
            let out = o.get("out").ok_or("--out DIR is required")?;
            let d = Loaded::read(std::path::Path::new(dir))?;
            let n = rundir::export_cases(&d, std::path::Path::new(out))?;
            println!(
                "{n} case(s) written to {}",
                shown_path(std::path::Path::new(out))
            );
            Ok(ExitCode::SUCCESS)
        }
        other => Err(format!("unknown compare subcommand {other:?}")),
    }
}

/// `compare check-tasks`: setup and one check reading per task, no agent.
fn compare_check_tasks(o: &compare::cli::Opts) -> Result<ExitCode, String> {
    use compare::process::{Extras, ProcessHost};
    let s = compare::cli::setup(o)?;
    if !s.config.at_keyboard {
        eprintln!(
            "reflex-bench compare check-tasks: refused: it runs setup steps on real apps; \
             give --i-am-at-the-keyboard in a time window you chose"
        );
        return Ok(ExitCode::from(2));
    }
    let Some(checker) = s.checker.clone() else {
        return Err("--check-cmd \"<cmd> {app} {predicate}\" is required".into());
    };
    s.config.selected(&s.file)?;
    println!(
        "REAL INPUT in 5 s: setup and cleanup steps of {} task(s), no agent. Ctrl-C stops.",
        s.config.selected(&s.file)?.len()
    );
    std::thread::sleep(Duration::from_secs(5));
    let extras = Extras {
        bench_root: compare::bench::default_root(),
        reflex_args: s.reflex_args.clone(),
        check_timeout: s.check_timeout,
        ..Extras::default()
    };
    let mut host = ProcessHost::new(
        s.reflex.clone(),
        Vec::new(),
        checker,
        reflex_plan::anthropic::SpendGuard::default_ledger_path(),
        extras,
    );
    let keep = untitled_before(&mut host)?;
    host.set_keep_untitled(Some(keep));
    let found = compare::run::check_tasks(&s.file, &s.config, &mut host, &mut |c| {
        eprintln!("{}: {:?}", c.task, c.outcome);
    });
    tidy_up(&mut host);
    let found = found?;
    drop(host);
    let summary = compare::run::check_tasks_summary(&found, &s.file);
    let md = format!("{}\n{summary}\n", compare::run::check_tasks_report(&found));
    match o.get("out") {
        Some(f) => {
            let path = std::path::Path::new(f);
            compare::rundir::write_private(path, md.as_bytes())
                .map_err(|e| format!("{}: {e}", shown_path(path)))?;
            println!("table written: {}", shown_path(path));
        }
        None => print!("{md}"),
    }
    println!("{summary}");
    Ok(
        if found
            .iter()
            .any(|c| c.outcome.is_problem() || !c.cleanup_ok)
        {
            ExitCode::from(1)
        } else {
            ExitCode::SUCCESS
        },
    )
}

/// The real host of one agent.
fn real_host(
    s: &compare::cli::Setup,
    o: &compare::cli::Opts,
    agent: Vec<String>,
    checker: Vec<String>,
) -> compare::process::ProcessHost {
    use compare::process::{Extras, ProcessHost};
    let extras = Extras {
        snapshot: s.snapshot.clone(),
        reflex_log_dir: o.get("reflex-log-dir").map(PathBuf::from),
        external_log_glob: o.get("external-log-glob").map(str::to_owned),
        bench_root: compare::bench::default_root(),
        reflex_args: s.reflex_args.clone(),
        check_timeout: s.check_timeout,
        keep_untitled: None,
        // The external agent's own reset; never given to Reflex's host.
        external_reset: (s.config.agent == compare::run::AgentKind::External)
            .then(|| s.external_reset.clone())
            .flatten(),
    };
    ProcessHost::new(
        s.reflex.clone(),
        agent,
        checker,
        reflex_plan::anthropic::SpendGuard::default_ledger_path(),
        extras,
    )
}

/// The untitled TextEdit documents open before a run: the baseline never
/// closes them.
fn untitled_before(host: &mut compare::process::ProcessHost) -> Result<Vec<String>, String> {
    host.textedit_untitled()
        .map_err(|e| format!("TextEdit could not be read before the run: {e}"))
}

/// The baseline once more, and Notes and Calendar hidden; what is left is
/// printed. Never quits Notes, Calendar or Obsidian.
fn tidy_up(host: &mut dyn compare::run::Host) -> bool {
    match compare::baseline::apply(host, &compare::baseline::TIDY, Duration::from_millis(250)) {
        Ok(notes) => {
            println!("tidied: bench windows closed, bench folder emptied but Bench vault, Notes and Calendar hidden");
            for n in notes {
                println!("  left open: {n}");
            }
            true
        }
        Err(e) => {
            println!("tidy did not finish: {e}");
            false
        }
    }
}

fn print_summary(results: &compare::run::CompareResults, run_dir: &std::path::Path) {
    let f = compare::report::Figures::of(&results.runs);
    println!(
        "\n{}: success {}, median {} s, spent ${:.4} (estimate){}",
        results.agent.name(),
        f.rate(),
        f.median(),
        results.spent_usd,
        match results.stopped {
            Some(r) => format!(", stopped early: {r:?}"),
            None => String::new(),
        }
    );
    if !results.left_for_human.is_empty() {
        println!("Left for you to tidy:");
        for l in &results.left_for_human {
            println!("  - {l}");
        }
    }
    println!("run directory: {}", shown_path(run_dir));
}

/// `compare tidy`: the baseline once, Notes and Calendar hidden.
fn compare_tidy(o: &compare::cli::Opts) -> Result<ExitCode, String> {
    o.check(&["i-am-at-the-keyboard"])?;
    if !o.flag("i-am-at-the-keyboard") {
        eprintln!(
            "reflex-bench compare tidy: refused: it closes bench windows and empties the bench \
             folder; give --i-am-at-the-keyboard"
        );
        return Ok(ExitCode::from(2));
    }
    let extras = compare::process::Extras {
        bench_root: compare::bench::default_root(),
        // No untitled document is closed: whose it is cannot be told.
        keep_untitled: None,
        ..compare::process::Extras::default()
    };
    let mut host =
        compare::process::ProcessHost::new(Vec::new(), Vec::new(), Vec::new(), None, extras);
    Ok(if tidy_up(&mut host) {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

/// `compare run`, and `compare rerun` with its parent.
fn compare_run(o: &compare::cli::Opts, parent: Option<String>) -> Result<ExitCode, String> {
    use compare::cli::{self, RunRequest};
    if let Some(pair) = cli::pair_opts(o)? {
        return compare_run_pair(o, pair, parent);
    }
    let s = cli::setup(o)?;
    // The refusal comes first: without the flag nothing else is looked at.
    if let Some(why) = s.config.refusal() {
        eprintln!("reflex-bench compare run: {why}");
        return Ok(ExitCode::from(2));
    }
    let Some(agent) = s.agent.clone() else {
        return Err("--agent external needs --external-cmd \"<cmd> {request}\"".into());
    };
    let Some(checker) = s.checker.clone() else {
        return Err(CHECK_CMD_NEEDED.into());
    };
    if s.external_reset.is_some() && s.config.agent != compare::run::AgentKind::External {
        return Err("--external-reset-cmd is for --agent external (or --agents)".into());
    }
    if o.flag("keep-model-output") && s.config.agent != compare::run::AgentKind::Reflex {
        return Err("--keep-model-output is for --agent reflex (or --agents)".into());
    }
    if o.flag("require-idle") {
        if let Err(why) = measure::check_idle() {
            eprintln!("reflex-bench compare run: refused, the machine is {why}");
            return Ok(ExitCode::from(EXIT_BUSY));
        }
    }
    let run_dir = match o.get("run-dir") {
        Some(p) => PathBuf::from(p),
        None => cli::default_run_dir(s.config.agent, reflex_types::now_unix_ms()),
    };
    print!("{}", compare::run::plan(&s.file, &s.config));
    println!(
        "\nREAL INPUT in 5 s. Ctrl-C stops this runner (the running agent is stopped with it); \
         Esc twice stops Reflex. Run directory: {}",
        shown_path(&run_dir)
    );
    std::thread::sleep(Duration::from_secs(5));
    let mut host = real_host(&s, o, agent, checker);
    let keep = untitled_before(&mut host)?;
    host.set_keep_untitled(Some(keep));
    let req = RunRequest {
        setup: &s,
        opts: o,
        run_dir: &run_dir,
        resume: o.flag("resume"),
        parent,
        out: o.get("out").map(PathBuf::from),
    };
    let results = cli::run_into_dir(req, &mut host, &mut |line| println!("{line}"));
    tidy_up(&mut host);
    let results = results?;
    drop(host);
    print_summary(&results, &run_dir);
    Ok(if results.runs.iter().any(|r| r.cleanup_failed) {
        println!("at least one cleanup failed: see the list above");
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

const CHECK_CMD_NEEDED: &str = "--check-cmd \"<cmd> {app} {predicate}\" is required: a read-only \
     command that exits 0 when the predicate holds on the app's accessibility tree and 1 when not";

/// `compare run --agents a,b`: both agents task by task, alternating who
/// goes first, each from the baseline, into two run directories.
fn compare_run_pair(
    o: &compare::cli::Opts,
    pair: [compare::cli::Opts; 2],
    parent: Option<String>,
) -> Result<ExitCode, String> {
    use compare::cli::{self, RunRequest};
    let [oa, ob] = pair;
    let sa = cli::setup(&oa)?;
    let mut sb = cli::setup(&ob)?;
    if let Some(why) = sa.config.refusal().or_else(|| sb.config.refusal()) {
        eprintln!("reflex-bench compare run: {why}");
        return Ok(ExitCode::from(2));
    }
    // One session: the two agents' markers differ only by their letter.
    sb.config.session = sa.config.session.clone();
    let (Some(agent_a), Some(agent_b)) = (sa.agent.clone(), sb.agent.clone()) else {
        return Err("--agents with external needs --external-cmd \"<cmd> {request}\"".into());
    };
    let Some(checker) = sa.checker.clone() else {
        return Err(CHECK_CMD_NEEDED.into());
    };
    if o.flag("require-idle") {
        if let Err(why) = measure::check_idle() {
            eprintln!("reflex-bench compare run: refused, the machine is {why}");
            return Ok(ExitCode::from(EXIT_BUSY));
        }
    }
    let now = reflex_types::now_unix_ms();
    let dir_of = |s: &compare::cli::Setup| match o.get("run-dir") {
        Some(p) => PathBuf::from(format!("{p}-{}", s.config.agent.name())),
        None => cli::default_run_dir(s.config.agent, now),
    };
    let (da, db) = (dir_of(&sa), dir_of(&sb));
    print!("{}", compare::run::plan(&sa.file, &sa.config));
    println!(
        "\nINTERLEAVED: {} and {} take turns on each task, each from the same baseline. \
         The budget is shared. REAL INPUT in 5 s. Ctrl-C stops this runner. Run directories: {}, {}",
        sa.config.agent.name(),
        sb.config.agent.name(),
        shown_path(&da),
        shown_path(&db)
    );
    std::thread::sleep(Duration::from_secs(5));
    let mut ha = real_host(&sa, &oa, agent_a, checker.clone());
    let mut hb = real_host(&sb, &ob, agent_b, checker);
    let keep = untitled_before(&mut ha)?;
    ha.set_keep_untitled(Some(keep.clone()));
    hb.set_keep_untitled(Some(keep));
    let reqs = [
        RunRequest {
            setup: &sa,
            opts: &oa,
            run_dir: &da,
            resume: o.flag("resume"),
            parent: parent.clone(),
            out: None,
        },
        RunRequest {
            setup: &sb,
            opts: &ob,
            run_dir: &db,
            resume: o.flag("resume"),
            parent,
            out: None,
        },
    ];
    let results = cli::run_pair_into_dirs(reqs, [&mut ha, &mut hb], &mut |line| println!("{line}"));
    tidy_up(&mut ha);
    let [ra, rb] = results?;
    print_summary(&ra, &da);
    print_summary(&rb, &db);
    println!(
        "check the shared start: reflex-bench compare audit {} {}",
        shown_path(&da),
        shown_path(&db)
    );
    Ok(
        if ra.runs.iter().chain(&rb.runs).any(|r| r.cleanup_failed) {
            println!("at least one cleanup failed: see the lists above");
            ExitCode::from(1)
        } else {
            ExitCode::SUCCESS
        },
    )
}

fn cmd_pending(id: &str) -> ExitCode {
    match pending::find(id) {
        Some(p) => {
            eprint!("{}", pending::explain(&p));
            ExitCode::from(pending::EXIT_NOT_BUILT)
        }
        None => ExitCode::from(2),
    }
}

fn main() -> ExitCode {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = raw_args.first().cloned() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let args = match Args::parse(raw_args.iter().skip(1).cloned()) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    if pending::find(&command).is_some() {
        return cmd_pending(&command);
    }
    let result = match command.as_str() {
        "results" => cmd_results(&args),
        "compare" => cmd_compare(&args, &raw_args),
        "suite" => cmd_suite(&args),
        "summarize" => cmd_summarize(&args),
        "confirmations" => cmd_confirmations(&args),
        "reaction" => cmd_reaction(&args),
        "inject" => cmd_inject(&args),
        "replay" => cmd_replay(&args),
        "h13" => cmd_h13(&args),
        "routes" => cmd_routes(&args),
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        other => Err(format!("unknown command {other:?}")),
    };
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("reflex-bench: {e}");
            ExitCode::from(2)
        }
    }
}
