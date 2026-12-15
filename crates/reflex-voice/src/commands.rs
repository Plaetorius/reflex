//! The benchmark command list.
//!
//! `bench/commands.txt` holds one spoken command per line. The trigger phrase
//! is marked inline with square brackets, exactly once per line:
//!
//! ```text
//! [open Slack] and message Jack
//! ```
//!
//! The reference text is the line without brackets (`open Slack and message
//! Jack`), and the trigger is the bracketed span (`open Slack`). Blank lines
//! and lines starting with `#` are not allowed, so line N is command N.

use thiserror::Error;

/// The command list shipped with the crate.
pub const COMMANDS_TXT: &str = include_str!("../bench/commands.txt");

/// One benchmark command.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Command {
    /// Stable id, `c001` to `c100`, from the 1-based line number.
    pub id: String,
    /// What the speaker says, without the trigger brackets.
    pub text: String,
    /// The trigger phrase, a contiguous part of `text`.
    pub trigger: String,
}

/// A command line could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CommandError {
    /// The line has no `[...]` trigger, more than one, or unbalanced brackets.
    #[error("line {line}: expected exactly one [trigger] span: {text:?}")]
    Trigger {
        /// 1-based line number.
        line: usize,
        /// The offending line.
        text: String,
    },
    /// The line is empty or only whitespace.
    #[error("line {line}: empty line")]
    Empty {
        /// 1-based line number.
        line: usize,
    },
}

/// Parses one line into its reference text and trigger.
pub fn parse_line(line_no: usize, line: &str) -> Result<Command, CommandError> {
    let line = line.trim();
    if line.is_empty() {
        return Err(CommandError::Empty { line: line_no });
    }
    let bad = || CommandError::Trigger {
        line: line_no,
        text: line.to_string(),
    };
    let open = line.find('[').ok_or_else(bad)?;
    let close = line.find(']').ok_or_else(bad)?;
    if close < open || line.matches('[').count() != 1 || line.matches(']').count() != 1 {
        return Err(bad());
    }
    let trigger = line[open + 1..close].trim().to_string();
    if trigger.is_empty() {
        return Err(bad());
    }
    let text = format!(
        "{}{}{}",
        &line[..open],
        &line[open + 1..close],
        &line[close + 1..]
    );
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    Ok(Command {
        id: format!("c{line_no:03}"),
        text,
        trigger,
    })
}

/// Parses a whole command file. Every line must be a command.
pub fn parse(contents: &str) -> Result<Vec<Command>, CommandError> {
    contents
        .lines()
        .enumerate()
        .map(|(i, l)| parse_line(i + 1, l))
        .collect()
}

/// The shipped command list, parsed.
pub fn builtin() -> Vec<Command> {
    parse(COMMANDS_TXT).expect("bench/commands.txt is checked by a unit test")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::score::trigger_exact_match;

    #[test]
    fn parses_trigger() {
        let c = parse_line(7, "[open Slack] and message Jack").unwrap();
        assert_eq!(c.id, "c007");
        assert_eq!(c.text, "open Slack and message Jack");
        assert_eq!(c.trigger, "open Slack");
        let c = parse_line(1, "please [scroll down]").unwrap();
        assert_eq!(c.text, "please scroll down");
    }

    #[test]
    fn rejects_bad_lines() {
        assert!(parse_line(1, "open Slack").is_err());
        assert!(parse_line(1, "[open] [Slack]").is_err());
        assert!(parse_line(1, "]open[ Slack").is_err());
        assert!(parse_line(1, "[] open").is_err());
        assert!(parse_line(1, "   ").is_err());
    }

    #[test]
    fn builtin_has_exactly_100_commands_each_with_a_trigger() {
        assert_eq!(COMMANDS_TXT.lines().count(), 100);
        let cmds = parse(COMMANDS_TXT).expect("every line parses");
        assert_eq!(cmds.len(), 100);
        let mut texts = std::collections::HashSet::new();
        for c in &cmds {
            assert!(!c.trigger.is_empty(), "{} has no trigger", c.id);
            // The trigger, as spoken, must be found in its own reference text.
            assert!(
                trigger_exact_match(&c.trigger, &c.text),
                "{}: trigger {:?} not in {:?}",
                c.id,
                c.trigger,
                c.text
            );
            assert!(
                texts.insert(c.text.to_lowercase()),
                "duplicate {:?}",
                c.text
            );
        }
        assert_eq!(cmds[0].id, "c001");
        assert_eq!(cmds[99].id, "c100");
    }
}
