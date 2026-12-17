//! `reflex-trials`: real-app trials (D29). See the crate README.
//!
//! ```text
//! reflex-trials observe [--apps fixture,notes,obsidian] [--snapshots 10] [--idle-secs 3] [--dump] --i-understand-this-drives-real-apps
//! reflex-trials act [--apps ...] [--runs 5] [--real] --i-understand-this-drives-real-apps
//! reflex-trials check --app <bundle id or key> --predicate <predicate> --i-understand-this-drives-real-apps
//! reflex-trials validate
//! ```

use std::process::ExitCode;

/// The flag every command that reaches a real app needs.
const CONSENT: &str = "--i-understand-this-drives-real-apps";

/// Parsed command line.
#[derive(Debug, Default)]
struct Args {
    cmd: String,
    apps: Vec<String>,
    snapshots: usize,
    idle_secs: u64,
    runs: usize,
    dump: bool,
    budget_ms: Option<u64>,
    interval_ms: u64,
    tag: Option<String>,
    routes: Option<Vec<usize>>,
    routines: Option<String>,
    max_nodes: Option<usize>,
    real: bool,
    keep_artifacts: bool,
    map: bool,
    open_first: bool,
    find_roles: Option<String>,
    slots: Vec<(String, String)>,
    app: Option<String>,
    predicate: Option<String>,
    consent: bool,
}

fn parse() -> Result<Args, String> {
    let mut a = Args {
        snapshots: 10,
        idle_secs: 3,
        runs: 5,
        ..Default::default()
    };
    let mut it = std::env::args().skip(1);
    a.cmd = it.next().unwrap_or_else(|| "help".into());
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().ok_or_else(|| format!("{name} needs a value"));
        match arg.as_str() {
            "--apps" => {
                a.apps = value("--apps")?
                    .split(',')
                    .map(|s| s.trim().to_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect()
            }
            "--snapshots" => {
                a.snapshots = value("--snapshots")?
                    .parse()
                    .map_err(|_| "bad --snapshots")?
            }
            "--idle-secs" => {
                a.idle_secs = value("--idle-secs")?
                    .parse()
                    .map_err(|_| "bad --idle-secs")?
            }
            "--runs" => a.runs = value("--runs")?.parse().map_err(|_| "bad --runs")?,
            "--dump" => a.dump = true,
            "--interval-ms" => {
                a.interval_ms = value("--interval-ms")?
                    .parse()
                    .map_err(|_| "bad --interval-ms")?
            }
            "--tag" => a.tag = Some(value("--tag")?),
            "--routines" => a.routines = Some(value("--routines")?),
            "--routes" => {
                a.routes = Some(
                    value("--routes")?
                        .split(',')
                        .map(|x| x.trim().parse::<usize>().map_err(|_| "bad --routes"))
                        .collect::<Result<_, _>>()?,
                )
            }
            "--budget-ms" => {
                a.budget_ms = Some(
                    value("--budget-ms")?
                        .parse()
                        .map_err(|_| "bad --budget-ms")?,
                )
            }
            "--max-nodes" => {
                a.max_nodes = Some(
                    value("--max-nodes")?
                        .parse()
                        .map_err(|_| "bad --max-nodes")?,
                )
            }
            "--real" => a.real = true,
            "--keep-artifacts" => a.keep_artifacts = true,
            "--map" => a.map = true,
            "--open-first" => a.open_first = true,
            "--find-roles" => a.find_roles = Some(value("--find-roles")?),
            "--slot" => {
                let v = value("--slot")?;
                let (k, v) = v.split_once('=').ok_or("--slot needs name=value")?;
                a.slots.push((k.to_owned(), v.to_owned()));
            }
            "--app" => a.app = Some(value("--app")?),
            "--predicate" => a.predicate = Some(value("--predicate")?),
            CONSENT => a.consent = true,
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    Ok(a)
}

fn main() -> ExitCode {
    let args = match parse() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    if args.cmd == "check" {
        return check(&args);
    }
    let result = match args.cmd.as_str() {
        "validate" => cli::validate(),
        "observe" | "act" if !args.consent => Err(format!(
            "{} reaches real apps (Notes, Obsidian). Rerun with {CONSENT} if you mean it.",
            args.cmd
        )),
        #[cfg(target_os = "macos")]
        "observe" => cli::observe(&args),
        #[cfg(target_os = "macos")]
        "act" => cli::act(&args),
        "help" | "--help" | "-h" => {
            println!("{}", HELP);
            Ok(())
        }
        other => Err(format!("unknown command {other:?}\n{HELP}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `check` answers through its exit status, as `reflex-bench compare run
/// --check-cmd` reads it: 0 holds, 1 does not hold, 3 unknown, 2 error.
fn check(args: &Args) -> ExitCode {
    use reflex_trials::check::ERROR_EXIT;
    if !args.consent {
        eprintln!("error: check reads a real app's tree. Rerun with {CONSENT} if you mean it.");
        return ExitCode::from(ERROR_EXIT);
    }
    #[cfg(target_os = "macos")]
    let result = cli::check(args);
    #[cfg(not(target_os = "macos"))]
    let result: Result<reflex_trials::check::Verdict, String> =
        Err("check reads the macOS accessibility API".into());
    match result {
        Ok(v) => ExitCode::from(v.exit_code()),
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(ERROR_EXIT)
        }
    }
}

const HELP: &str = "usage:
  reflex-trials validate
  reflex-trials check --app BUNDLE_ID_OR_KEY --predicate PREDICATE [--budget-ms MS] [--max-nodes N] --i-understand-this-drives-real-apps
  reflex-trials observe [--apps fixture,notes,obsidian] [--snapshots N] [--idle-secs S] [--dump] [--interval-ms MS] [--tag NAME] [--budget-ms MS] [--max-nodes N] --i-understand-this-drives-real-apps
  reflex-trials act [--apps fixture,notes,obsidian] [--runs N] [--routes 0,1] [--routines ID_PART] [--real] [--keep-artifacts] [--map] [--open-first] [--slot NAME=VALUE] [--budget-ms MS] [--max-nodes N] [--tag NAME] --i-understand-this-drives-real-apps

observe and check are read-only. check exits 0 when the predicate holds, 1 when it
does not, 3 when it cannot be told from what was read, 2 on error. act is a dry run unless --real is given.";

mod cli;
