//! The interactive labeling flow.
//!
//! Answers are read line by line from any [`BufRead`], so the flow can be
//! driven by a terminal or by a pipe. Each label is saved as soon as it is
//! complete, so quitting or a crash loses at most the request in progress.

use crate::error::{Error, Result};
use crate::record::{tier_from_number, tier_number, Label};
use crate::store::Store;
use reflex_types::RoutineId;
use std::io::{BufRead, Write};

/// What a labeling session did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LabelSummary {
    /// Requests labeled in this session.
    pub labeled: usize,
    /// Requests skipped in this session (they stay unlabeled).
    pub skipped: usize,
    /// True if the user quit (with `q` or end of input) before the end.
    pub quit: bool,
    /// Unlabeled requests left in the file after the session.
    pub remaining: usize,
}

enum Answer<T> {
    Value(T),
    Skip,
    Quit,
}

fn write_out<W: Write>(out: &mut W, s: &str) -> Result<()> {
    out.write_all(s.as_bytes())
        .and_then(|()| out.flush())
        .map_err(Error::io("write", "<stdout>"))
}

/// Reads one line; `None` at end of input.
fn read_answer<R: BufRead>(input: &mut R) -> Result<Option<String>> {
    let mut buf = Vec::new();
    let n = input
        .read_until(b'\n', &mut buf)
        .map_err(Error::io("read", "<stdin>"))?;
    if n == 0 {
        return Ok(None);
    }
    Ok(Some(String::from_utf8_lossy(&buf).trim().to_owned()))
}

/// Asks `prompt` until `parse` accepts the answer. End of input quits.
fn ask<R: BufRead, W: Write, T>(
    input: &mut R,
    out: &mut W,
    prompt: &str,
    retry: &str,
    parse: impl Fn(&str) -> Option<Answer<T>>,
) -> Result<Answer<T>> {
    loop {
        write_out(out, prompt)?;
        let Some(line) = read_answer(input)? else {
            write_out(out, "\n")?;
            return Ok(Answer::Quit);
        };
        match parse(&line) {
            Some(a) => return Ok(a),
            None => write_out(out, retry)?,
        }
    }
}

/// Which requests a labeling session walks through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    /// Only requests without a label (the default).
    Unlabeled,
    /// Every request, labeled or not, so wrong labels can be corrected.
    All,
    /// The requests with these ids, in the order given.
    Ids(Vec<String>),
}

/// Runs one labeling session over every unlabeled request in `store`.
///
/// For each request it shows the text on `out` and asks for the tier
/// (`1`, `2`, `3`, `s` to skip, `q` to quit), the routine id (empty for
/// none) and whether the action is reversible (`y`/`n`). End of input at
/// any prompt quits without saving the request in progress.
pub fn label_session<R: BufRead, W: Write>(
    store: &Store,
    input: &mut R,
    out: &mut W,
) -> Result<LabelSummary> {
    label_selected(store, &Selection::Unlabeled, input, out)
}

/// Like [`label_session`], over the requests in `selection`.
///
/// For a request that already has a label, the current label is shown and
/// a new answer replaces it; `s` keeps it unchanged. With
/// [`Selection::Ids`], an id that matches no record is an error and nothing
/// is asked.
pub fn label_selected<R: BufRead, W: Write>(
    store: &Store,
    selection: &Selection,
    input: &mut R,
    out: &mut W,
) -> Result<LabelSummary> {
    let mut log = store.load()?;
    let ids = match selection {
        Selection::Unlabeled => log.unlabeled_ids(),
        Selection::All => log.records().map(|r| r.id.clone()).collect(),
        Selection::Ids(ids) => {
            if ids.iter().any(|id| log.get_mut(id).is_none()) {
                return Err(Error::Usage("no record has that id".into()));
            }
            ids.clone()
        }
    };
    let total = ids.len();
    let mut summary = LabelSummary::default();

    if total == 0 {
        write_out(out, "Nothing to label.\n")?;
        return Ok(summary);
    }
    let what = if *selection == Selection::Unlabeled {
        "unlabeled request(s)"
    } else {
        "request(s); a new answer replaces the current label, s keeps it"
    };
    write_out(
        out,
        &format!(
            "{total} {what}. Tiers: 1 = reflex (exact routine trigger), \
             2 = decide (local model picks among options), 3 = plan (cloud LLM).\n"
        ),
    )?;

    for (i, id) in ids.iter().enumerate() {
        let Some(record) = log.get_mut(id) else {
            continue;
        };
        let header = format!(
            "\n[{}/{}] {} {}\n  {}\n",
            i + 1,
            total,
            record.ts,
            record.source.as_str(),
            record.text
        );
        write_out(out, &header)?;
        if let Some(run) = &record.run {
            let handled = format!(
                "  app: tier {}, route {}, {}{}\n",
                tier_number(run.tier),
                run.route.as_deref().unwrap_or("(none)"),
                if run.ok { "ok" } else { "failed" },
                run.time_to_done_ms()
                    .map_or_else(String::new, |ms| format!(", done in {ms} ms"))
            );
            write_out(out, &handled)?;
        }
        if let Some(l) = &record.label {
            let current = format!(
                "  current label: tier {}, routine {}, {}\n",
                tier_number(l.tier),
                l.routine.as_ref().map_or("(none)", |r| r.as_str()),
                if l.reversible {
                    "reversible"
                } else {
                    "not reversible"
                }
            );
            write_out(out, &current)?;
        }

        let tier = ask(
            input,
            out,
            "tier (1/2/3, s = skip, q = quit): ",
            "  please answer 1, 2, 3, s or q\n",
            |a| match a {
                "s" | "skip" => Some(Answer::Skip),
                "q" | "quit" => Some(Answer::Quit),
                _ => a
                    .parse::<u8>()
                    .ok()
                    .and_then(tier_from_number)
                    .map(Answer::Value),
            },
        )?;
        let tier = match tier {
            Answer::Value(t) => t,
            Answer::Skip => {
                summary.skipped += 1;
                continue;
            }
            Answer::Quit => {
                summary.quit = true;
                break;
            }
        };

        let routine = ask(
            input,
            out,
            "routine id (for example slack.dm, empty for none): ",
            "  a routine id has no spaces\n",
            |a| {
                if a.is_empty() {
                    Some(Answer::Value(None))
                } else if a.chars().any(char::is_whitespace) {
                    None
                } else {
                    Some(Answer::Value(Some(RoutineId::from(a))))
                }
            },
        )?;
        let Answer::Value(routine) = routine else {
            summary.quit = true;
            break;
        };

        let reversible = ask(
            input,
            out,
            "reversible (y/n): ",
            "  please answer y or n\n",
            |a| match a.to_ascii_lowercase().as_str() {
                "y" | "yes" => Some(Answer::Value(true)),
                "n" | "no" => Some(Answer::Value(false)),
                _ => None,
            },
        )?;
        let Answer::Value(reversible) = reversible else {
            summary.quit = true;
            break;
        };

        record.label = Some(Label {
            tier,
            routine,
            reversible,
        });
        store.save(&mut log)?;
        summary.labeled += 1;
    }

    summary.remaining = log.unlabeled_ids().len();
    Ok(summary)
}
