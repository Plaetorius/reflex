//! The interactive labeling flow.
//!
//! Answers are read line by line from any [`BufRead`], so the flow can be
//! driven by a terminal or by a pipe. Each label is saved as soon as it is
//! complete, so quitting or a crash loses at most the request in progress.

use crate::error::{Error, Result};
use crate::record::{tier_from_number, Label};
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
    let mut log = store.load()?;
    let ids = log.unlabeled_ids();
    let total = ids.len();
    let mut summary = LabelSummary::default();

    if total == 0 {
        write_out(out, "Nothing to label.\n")?;
        return Ok(summary);
    }
    write_out(
        out,
        &format!(
            "{total} unlabeled request(s). Tiers: 1 = reflex (exact routine trigger), \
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
