//! `tail`: print the last requests and follow the log as new ones arrive.

use crate::error::{Error, Result};
use crate::outcomes::outcome_kind;
use crate::record::{tier_number, Record};
use crate::report::{tier_name, NO_ROUTE};
use crate::store::{EntryRef, Store};
use std::io::Write;
use std::time::{Duration, SystemTime};

/// Options for [`tail`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TailOptions {
    /// How many of the existing lines to print first.
    pub lines: usize,
    /// Keep watching for new lines.
    pub follow: bool,
    /// How often to look for new lines when following.
    pub poll: Duration,
}

impl Default for TailOptions {
    fn default() -> Self {
        TailOptions {
            lines: 10,
            follow: true,
            poll: Duration::from_millis(250),
        }
    }
}

/// One line of `tail` output for a record. Includes the request text: it is
/// printed only to the user's own terminal.
pub fn format_line(r: &Record) -> String {
    let label = if r.label.is_some() { "labeled" } else { "" };
    match &r.run {
        None => format!(
            "{}  {:<5}  {:<7}  {}",
            r.ts,
            r.source.as_str(),
            label,
            r.text
        ),
        Some(run) => {
            let done = run
                .time_to_done_ms()
                .map_or_else(|| "not done".to_owned(), |ms| format!("{ms} ms"));
            format!(
                "{}  t{} {:<6}  {:<16}  {:<9}  {:<6}  {}",
                r.ts,
                tier_number(run.tier),
                tier_name(run.tier),
                run.route.as_deref().unwrap_or(NO_ROUTE),
                done,
                if run.dry_run {
                    "dry run".to_owned()
                } else if run.ok {
                    "ok".to_owned()
                } else {
                    format!("FAILED {}", outcome_kind(run))
                },
                r.text
            )
        }
    }
}

fn print<W: Write>(out: &mut W, e: EntryRef<'_>) -> Result<()> {
    let line = match e {
        EntryRef::Record(r) => format_line(r),
        EntryRef::Corrupt(c) => format!("line {}: skipped, {}", c.line, c.reason),
    };
    writeln!(out, "{line}")
        .and_then(|()| out.flush())
        .map_err(Error::io("write", "<stdout>"))
}

/// Prints the last `opts.lines` lines of the log, then, when following,
/// every new line as it arrives, until `keep_going` returns false.
///
/// Lines are tracked by position, which a `label` rewrite preserves, so a
/// rewrite does not print anything twice.
pub fn tail<W: Write>(
    store: &Store,
    opts: TailOptions,
    out: &mut W,
    keep_going: &dyn Fn() -> bool,
) -> Result<()> {
    let stamp = |s: &Store| -> Option<(u64, SystemTime)> {
        let m = std::fs::metadata(s.path()).ok()?;
        Some((m.len(), m.modified().ok()?))
    };
    // Stamp before the read, as each turn below does: a write between the
    // two then shows as a change and is read, instead of being stamped
    // as seen without having been read.
    let mut last = stamp(store);
    let log = store.load()?;
    let skip = log.len().saturating_sub(opts.lines);
    for e in log.entries().skip(skip) {
        print(out, e)?;
    }
    let mut seen = log.len();
    while opts.follow && keep_going() {
        std::thread::sleep(opts.poll);
        let now = stamp(store);
        if now == last {
            continue;
        }
        last = now;
        let log = store.load()?;
        for e in log.entries().skip(seen) {
            print(out, e)?;
        }
        seen = log.len();
    }
    Ok(())
}
