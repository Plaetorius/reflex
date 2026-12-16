//! Command-line front end, kept in the library so it can be tested in process.
//!
//! Usage errors never echo the arguments, because an argument can be the
//! text of a private request.

use crate::corrections::CorrectionLog;
use crate::error::{Error, Result};
use crate::hash::Hasher;
use crate::label::{label_selected, Selection};
use crate::outcomes;
use crate::record::Source;
use crate::recorder::{forget, hash_from_env};
use crate::report;
use crate::report::{render_text, Report};
use crate::resolutions::ResolutionLog;
use crate::sound;
use crate::store::{Log, Store};
use crate::store::{CORRECTIONS_FILE, RESOLUTIONS_FILE, SOUNDS_FILE};
use crate::tail::{tail, TailOptions};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

/// The help text.
pub const USAGE: &str = "\
reflex-log: the local request log of Reflex. Label requests to test H1 and H2,
and see what the app did: tier, route, time-to-done, success.

USAGE:
    reflex-log [--file <path>] <command> [options]

COMMANDS:
    add <text>...              record one typed request by hand (words are joined by spaces)
    capture [--source S]       record one request per stdin line until EOF;
                               S is voice or typed (default typed); blank lines are skipped
    label [--all]              label unlabeled requests interactively (answers from stdin);
                               --all walks every request so wrong labels can be corrected
    relabel <id>...            label the requests with these ids again (ids from `export`)
    report [--json]            H1 and H2, and per tier and route: success, median and p95
                               time-to-done and time-to-first-action, the slowest ten;
                               outcomes (real vs dry run, typed vs spoken), top failing
                               routines, no-match count; transcript corrections per rule,
                               term error rate on reviewed requests, and proxies
    misses                     requests the app sent to tier 3, most frequent first
    failures [-n N] [--text]   the last N (default 20) real requests that did not succeed:
                               time, tier, routine, outcome, id; --text adds the request text
    tail [-n N] [--no-follow]  print the last N requests (default 10) and follow new ones
    sounds [--prune [--keep N]]
                               counts of the sound log (vectors are never printed): samples,
                               successful samples, per routine and entity, how many reach 10;
                               --prune keeps only the newest N (default 200) samples per
                               routine and per entity, and runs only when asked
    forget [--yes]             delete the request log and everything beside it: sounds.jsonl,
                               corrections.jsonl, resolutions.jsonl, actions.jsonl and the
                               hash salt
                               (asks first without --yes)
    export                     print all records as JSONL
    help                       print this help

OPTIONS:
    --file <path>              log file (default:
                               ~/Library/Application Support/Reflex/logs/requests.jsonl)
    --                         end of options: everything after is text, for `add -5 degrees`

ENVIRONMENT:
    REFLEX_LOG_HASH=1          store a salted hash of each new request instead of its words

Nothing leaves this machine.
";

#[derive(Debug)]
enum Arg {
    Flag(String),
    Pos(String),
}

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Add(String),
    Capture(Source),
    Label(Selection),
    Report { json: bool },
    Export,
    Misses,
    Failures { n: usize, text: bool },
    Sounds { prune: Option<usize> },
    Forget { yes: bool },
    Tail { lines: usize, follow: bool },
    Help,
}

#[derive(Debug)]
struct Parsed {
    file: Option<PathBuf>,
    command: Command,
}

fn usage(msg: &str) -> Error {
    Error::Usage(format!("{msg} (run `reflex-log help`)"))
}

/// `tail` takes positionals only as the value of `-n`; the option loop
/// rejects any other, so nothing to check up front.
fn no_positionals_after_flags(_rest: &[Arg], _cmd: &str) -> Result<()> {
    Ok(())
}

fn parse(args: &[String]) -> Result<Parsed> {
    let mut file = None;
    let mut items = Vec::new();
    let mut it = args.iter();
    let mut options_done = false;
    while let Some(a) = it.next() {
        if options_done {
            items.push(Arg::Pos(a.clone()));
        } else if a == "--" {
            options_done = true;
        } else if a == "--file" {
            let v = it.next().ok_or_else(|| usage("--file needs a path"))?;
            file = Some(PathBuf::from(v));
        } else if let Some(v) = a.strip_prefix("--file=") {
            file = Some(PathBuf::from(v));
        } else if a == "-h" || a == "--help" {
            items.push(Arg::Pos("help".into()));
        } else if a.len() > 1 && a.starts_with('-') {
            items.push(Arg::Flag(a.clone()));
        } else {
            items.push(Arg::Pos(a.clone()));
        }
    }

    let mut items = items.into_iter();
    let name = match items.next() {
        None => {
            return Ok(Parsed {
                file,
                command: Command::Help,
            })
        }
        Some(Arg::Pos(n)) => n,
        Some(Arg::Flag(_)) => return Err(usage("unknown option before the command")),
    };
    let rest: Vec<Arg> = items.collect();

    let no_positionals = |cmd: &str| -> Result<()> {
        if rest.iter().any(|a| matches!(a, Arg::Pos(_))) {
            Err(usage(&format!("`{cmd}` takes no arguments")))
        } else {
            Ok(())
        }
    };

    let command = match name.as_str() {
        "add" => {
            let mut words = Vec::new();
            for a in rest {
                match a {
                    Arg::Pos(w) => words.push(w),
                    Arg::Flag(_) => {
                        return Err(usage(
                            "unknown option for `add`; put text that starts with '-' after --",
                        ))
                    }
                }
            }
            let text = words.join(" ");
            if text.trim().is_empty() {
                return Err(usage("`add` needs the request text"));
            }
            Command::Add(text)
        }
        "capture" => {
            let mut source = Source::Typed;
            let mut flags = rest.iter();
            while let Some(a) = flags.next() {
                match a {
                    Arg::Flag(f) if f == "--source" => match flags.next() {
                        Some(Arg::Pos(v)) => source = v.parse()?,
                        _ => return Err(usage("--source needs voice or typed")),
                    },
                    Arg::Flag(f) if f.starts_with("--source=") => {
                        source = f["--source=".len()..].parse()?;
                    }
                    Arg::Flag(_) => return Err(usage("unknown option for `capture`")),
                    Arg::Pos(_) => {
                        return Err(usage("`capture` reads requests from stdin, not arguments"))
                    }
                }
            }
            Command::Capture(source)
        }
        "label" => {
            no_positionals("label")?;
            let mut selection = Selection::Unlabeled;
            for a in &rest {
                match a {
                    Arg::Flag(f) if f == "--all" => selection = Selection::All,
                    _ => return Err(usage("unknown option for `label`")),
                }
            }
            Command::Label(selection)
        }
        "relabel" => {
            let mut ids = Vec::new();
            for a in rest {
                match a {
                    Arg::Pos(id) => ids.push(id),
                    Arg::Flag(_) => return Err(usage("unknown option for `relabel`")),
                }
            }
            if ids.is_empty() {
                return Err(usage(
                    "`relabel` needs at least one record id (see `export`)",
                ));
            }
            Command::Label(Selection::Ids(ids))
        }
        "tail" => {
            no_positionals_after_flags(&rest, "tail")?;
            let (mut lines, mut follow) = (10, true);
            let mut it = rest.iter();
            while let Some(a) = it.next() {
                let n = match a {
                    Arg::Flag(f) if f == "--no-follow" => {
                        follow = false;
                        continue;
                    }
                    Arg::Flag(f) if f == "-n" || f == "--lines" => match it.next() {
                        Some(Arg::Pos(v)) => v.as_str(),
                        _ => return Err(usage("-n needs a number")),
                    },
                    Arg::Flag(f) if f.starts_with("--lines=") => &f["--lines=".len()..],
                    _ => return Err(usage("unknown option for `tail`")),
                };
                lines = n.parse().map_err(|_| usage("-n needs a number"))?;
            }
            Command::Tail { lines, follow }
        }
        "failures" => {
            let (mut n, mut text) = (outcomes::RECENT_FAILURES, false);
            let mut it = rest.iter();
            while let Some(a) = it.next() {
                let v = match a {
                    Arg::Flag(f) if f == "--text" => {
                        text = true;
                        continue;
                    }
                    Arg::Flag(f) if f == "-n" => match it.next() {
                        Some(Arg::Pos(v)) => v.as_str(),
                        _ => return Err(usage("-n needs a number")),
                    },
                    _ => return Err(usage("unknown option for `failures`")),
                };
                n = v.parse().map_err(|_| usage("-n needs a number"))?;
            }
            Command::Failures { n, text }
        }
        "forget" => {
            no_positionals("forget")?;
            let mut yes = false;
            for a in &rest {
                match a {
                    Arg::Flag(f) if f == "--yes" => yes = true,
                    _ => return Err(usage("unknown option for `forget`")),
                }
            }
            Command::Forget { yes }
        }
        "sounds" => {
            let mut prune = None;
            let mut it = rest.iter();
            while let Some(a) = it.next() {
                match a {
                    Arg::Flag(f) if f == "--prune" => {
                        prune = Some(prune.unwrap_or(sound::DEFAULT_KEEP));
                    }
                    Arg::Flag(f) if f == "--keep" || f.starts_with("--keep=") => {
                        let v = match f.strip_prefix("--keep=") {
                            Some(v) => v,
                            None => match it.next() {
                                Some(Arg::Pos(v)) => v.as_str(),
                                _ => return Err(usage("--keep needs a number")),
                            },
                        };
                        let n: usize = v.parse().map_err(|_| usage("--keep needs a number"))?;
                        if n == 0 {
                            return Err(usage("--keep must be at least 1; use `forget` to delete"));
                        }
                        prune = Some(n);
                    }
                    _ => return Err(usage("unknown option for `sounds`")),
                }
            }
            Command::Sounds { prune }
        }
        "misses" | "export" | "help" => {
            no_positionals(&name)?;
            if rest.iter().any(|a| matches!(a, Arg::Flag(_))) {
                return Err(usage(&format!("unknown option for `{name}`")));
            }
            match name.as_str() {
                "export" => Command::Export,
                "misses" => Command::Misses,
                _ => Command::Help,
            }
        }
        "report" => {
            no_positionals("report")?;
            let mut json = false;
            for a in &rest {
                match a {
                    Arg::Flag(f) if f == "--json" => json = true,
                    _ => return Err(usage("unknown option for `report`")),
                }
            }
            Command::Report { json }
        }
        _ => return Err(usage("unknown command")),
    };
    Ok(Parsed { file, command })
}

fn warn_corrupt<E: Write>(log: &Log, err: &mut E) {
    for c in log.corrupt() {
        let _ = writeln!(
            err,
            "warning: line {} skipped: {} (the line is kept in the file)",
            c.line, c.reason
        );
    }
}

/// Earlier versions kept the hand-captured log one directory up. Move it to
/// the new place when only the old file exists; warn when both do. Paths are
/// printed with `~`, never written into a record.
fn migrate_legacy<E: Write>(path: &Path, err: &mut E) {
    let Ok(legacy) = Store::legacy_path() else {
        return;
    };
    if !legacy.is_file() {
        return;
    }
    let old = "~/Library/Application Support/Reflex/requests.jsonl";
    let new = "~/Library/Application Support/Reflex/logs/requests.jsonl";
    if path.exists() {
        let _ = writeln!(
            err,
            "warning: an older log at {old} is not included; merge it with \
             `reflex-log --file \"$HOME/Library/Application Support/Reflex/requests.jsonl\" export >> \"$HOME/Library/Application Support/Reflex/logs/requests.jsonl\"` \
             and then delete it"
        );
        return;
    }
    let moved = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::rename(&legacy, path));
    match moved {
        Ok(()) => {
            let _ = writeln!(err, "moved the log from {old} to {new}");
        }
        Err(e) => {
            let _ = writeln!(err, "warning: could not move the older log at {old}: {e}");
        }
    }
}

fn out_err(e: std::io::Error) -> Error {
    Error::Io {
        op: "write",
        path: "<stdout>".into(),
        source: e,
    }
}

fn execute<R: BufRead, O: Write, E: Write>(
    parsed: Parsed,
    stdin: &mut R,
    out: &mut O,
    err: &mut E,
) -> Result<()> {
    if parsed.command == Command::Help {
        return out.write_all(USAGE.as_bytes()).map_err(out_err);
    }
    let store = match parsed.file {
        Some(p) => Store::new(p),
        None => {
            let path = Store::default_path()?;
            migrate_legacy(&path, err);
            Store::new(path)
        }
    };
    let hasher = || -> Result<Option<Hasher>> {
        if !hash_from_env() {
            return Ok(None);
        }
        let dir = store.path().parent().unwrap_or(Path::new("."));
        Hasher::load_or_create(dir).map(Some)
    };
    match parsed.command {
        Command::Help => Ok(()),
        Command::Add(text) => {
            let rec = store.add_with(Source::Typed, &text, hasher()?.as_ref())?;
            writeln!(out, "recorded {}", rec.id).map_err(out_err)
        }
        Command::Capture(source) => {
            let n = store.capture_with(stdin, source, hasher()?.as_ref())?;
            let _ = writeln!(err, "recorded {n} request(s)");
            Ok(())
        }
        Command::Label(selection) => {
            warn_corrupt(&store.load()?, err);
            let s = label_selected(&store, &selection, stdin, out)?;
            writeln!(
                out,
                "\nlabeled {}, skipped {}, {} unlabeled left{}",
                s.labeled,
                s.skipped,
                s.remaining,
                if s.quit { " (quit)" } else { "" }
            )
            .map_err(out_err)
        }
        Command::Report { json } => {
            let log = store.load()?;
            warn_corrupt(&log, err);
            let corrections =
                CorrectionLog::load(&Store::new(store.path().with_file_name(CORRECTIONS_FILE)))?;
            for (line, reason) in &corrections.corrupt {
                let _ = writeln!(
                    err,
                    "warning: corrections line {line} skipped: {reason} (the line is kept in the file)"
                );
            }
            let resolutions =
                ResolutionLog::load(&Store::new(store.path().with_file_name(RESOLUTIONS_FILE)))?;
            for (line, reason) in &resolutions.corrupt {
                let _ = writeln!(
                    err,
                    "warning: resolutions line {line} skipped: {reason} (the line is kept in the file)"
                );
            }
            let report = Report::build_full(&log, &corrections, &resolutions);
            let text = if json {
                report.to_json() + "\n"
            } else {
                render_text(&report)
            };
            out.write_all(text.as_bytes()).map_err(out_err)
        }
        Command::Failures { n, text } => {
            let log = store.load()?;
            warn_corrupt(&log, err);
            let failures = outcomes::recent_failures(&log, n);
            out.write_all(outcomes::render_failures(&failures, text).as_bytes())
                .map_err(out_err)
        }
        Command::Misses => {
            let log = store.load()?;
            warn_corrupt(&log, err);
            let misses = report::misses(&log);
            if misses.is_empty() {
                return writeln!(out, "no request fell through to tier 3").map_err(out_err);
            }
            writeln!(
                out,
                "{:>5}  request sent to tier 3 (candidates for new routes)",
                "count"
            )
            .map_err(out_err)?;
            for (text, n) in misses {
                writeln!(out, "{n:>5}  {text}").map_err(out_err)?;
            }
            Ok(())
        }
        Command::Sounds { prune } => {
            let sounds = Store::new(store.path().with_file_name(SOUNDS_FILE));
            if let Some(keep) = prune {
                let p = sound::prune(&sounds, keep)?;
                writeln!(
                    out,
                    "pruned: kept {} samples, removed {} (newest {keep} per routine and per entity)",
                    p.kept, p.removed
                )
                .map_err(out_err)?;
            }
            let counts = sound::count(&sounds)?;
            for (line, reason) in &counts.corrupt {
                let _ = writeln!(
                    err,
                    "warning: sounds line {line} skipped: {reason} (the line is kept in the file)"
                );
            }
            out.write_all(sound::render_counts(&counts).as_bytes())
                .map_err(out_err)
        }
        Command::Forget { yes } => {
            if !yes {
                write!(
                    out,
                    "This deletes the request log, the sound log, the correction log, the action \
                     log and the hash salt beside it. Type yes to continue: "
                )
                .and_then(|()| out.flush())
                .map_err(out_err)?;
                let mut answer = String::new();
                stdin
                    .read_line(&mut answer)
                    .map_err(Error::io("read", "<stdin>"))?;
                if answer.trim() != "yes" {
                    return writeln!(out, "\nnothing deleted").map_err(out_err);
                }
            }
            let removed = forget(store.path())?;
            if removed.is_empty() {
                writeln!(out, "nothing to delete").map_err(out_err)
            } else {
                writeln!(out, "deleted {}", removed.join(", ")).map_err(out_err)
            }
        }
        Command::Tail { lines, follow } => {
            let opts = TailOptions {
                lines,
                follow,
                ..TailOptions::default()
            };
            tail(&store, opts, out, &|| true)
        }
        Command::Export => {
            let log = store.load()?;
            warn_corrupt(&log, err);
            log.export(out).map(|_| ())
        }
    }
}

/// Runs the CLI with `args` (without the program name) and returns the exit
/// code: 0 on success, 2 on a usage error, 1 on any other error.
pub fn run<R: BufRead, O: Write, E: Write>(
    args: &[String],
    stdin: &mut R,
    out: &mut O,
    err: &mut E,
) -> i32 {
    let result = parse(args).and_then(|p| execute(p, stdin, out, err));
    let _ = out.flush();
    match result {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(err, "reflex-log: {e}");
            if matches!(e, Error::Usage(_)) {
                2
            } else {
                1
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Result<Parsed> {
        parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn parses_commands_and_global_file() {
        let x = p(&["--file", "/tmp/x", "add", "open", "slack"]).unwrap();
        assert_eq!(x.file, Some(PathBuf::from("/tmp/x")));
        assert_eq!(x.command, Command::Add("open slack".into()));
        let x = p(&["report", "--json", "--file=/tmp/y"]).unwrap();
        assert_eq!(x.file, Some(PathBuf::from("/tmp/y")));
        assert_eq!(x.command, Command::Report { json: true });
        let x = p(&["capture", "--source", "voice"]).unwrap();
        assert_eq!(x.command, Command::Capture(Source::Voice));
        let x = p(&["capture", "--source=typed"]).unwrap();
        assert_eq!(x.command, Command::Capture(Source::Typed));
        let x = p(&["add", "--", "-5", "degrees", "--file"]).unwrap();
        assert_eq!(x.command, Command::Add("-5 degrees --file".into()));
        assert_eq!(x.file, None);
        assert_eq!(p(&[]).unwrap().command, Command::Help);
        assert_eq!(
            p(&["label"]).unwrap().command,
            Command::Label(Selection::Unlabeled)
        );
        assert_eq!(
            p(&["label", "--all"]).unwrap().command,
            Command::Label(Selection::All)
        );
        assert_eq!(
            p(&["relabel", "r1", "r2"]).unwrap().command,
            Command::Label(Selection::Ids(vec!["r1".into(), "r2".into()]))
        );
        assert!(matches!(p(&["relabel"]), Err(Error::Usage(_))));
        assert!(matches!(p(&["label", "--secret"]), Err(Error::Usage(_))));
    }

    #[test]
    fn usage_errors_do_not_echo_arguments() {
        for args in [
            &["dm jack about the secret"][..],
            &["add", "-secret"][..],
            &["capture", "--source", "secret"][..],
            &["report", "secret"][..],
            &["add"][..],
        ] {
            let e = p(args).unwrap_err();
            assert!(matches!(e, Error::Usage(_)), "{args:?}");
            assert!(!e.to_string().contains("secret"), "{e}");
        }
    }
}
