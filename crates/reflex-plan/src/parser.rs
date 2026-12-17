//! Incremental parser: deltas in, lines out as soon as each is complete.

use crate::wire::{parse_line_repaired, LineError, WireLine};

/// Default longest line, in bytes.
pub const DEFAULT_MAX_LINE_BYTES: usize = 16 * 1024;
/// Default most step lines in one request.
pub const DEFAULT_MAX_STEPS: usize = 64;

/// Turns arriving output into [`WireLine`]s, one per complete line.
///
/// Input is bytes, so a delta may end anywhere: mid-line, mid-escape or in
/// the middle of a UTF-8 character. A line is decoded only once its newline
/// has arrived. Blank lines and Markdown code fences (lines starting with
/// three backticks) are skipped, and so is prose: a line that does not
/// start with `{` is the model thinking aloud, never a line of the plan
/// (counted in [`LineParser::prose_lines`]). Nothing in it is run. A trailing line with no newline is parsed
/// by [`LineParser::finish`] at the end of a turn.
///
/// Memory is bounded: at most `max_line_bytes` of an unfinished line are
/// kept. A longer line yields one [`LineError::TooLong`] and its remaining
/// bytes are dropped up to its newline. After `max_steps` step lines, every
/// further step line yields [`LineError::TooManySteps`].
#[derive(Debug)]
pub struct LineParser {
    buf: Vec<u8>,
    discarding: bool,
    max_line_bytes: usize,
    max_steps: usize,
    steps: usize,
    prose: usize,
    repaired: usize,
}

impl Default for LineParser {
    fn default() -> Self {
        LineParser::new(DEFAULT_MAX_LINE_BYTES, DEFAULT_MAX_STEPS)
    }
}

impl LineParser {
    /// A parser with these limits.
    pub fn new(max_line_bytes: usize, max_steps: usize) -> Self {
        LineParser {
            buf: Vec::new(),
            discarding: false,
            max_line_bytes,
            max_steps,
            steps: 0,
            prose: 0,
            repaired: 0,
        }
    }

    /// Prose lines skipped so far (lines not starting with `{`).
    pub fn prose_lines(&self) -> usize {
        self.prose
    }

    /// Lines taken after a repair of a harmless variant so far (see
    /// [`crate::wire::parse_line_repaired`]).
    pub fn repaired_lines(&self) -> usize {
        self.repaired
    }

    /// Step lines seen so far, including any over the limit.
    pub fn steps_seen(&self) -> usize {
        self.steps
    }

    /// Bytes of the unfinished line held now. Never more than the line limit.
    pub fn buffered(&self) -> usize {
        self.buf.len()
    }

    /// Feeds a delta. Returns the lines it completed, in order.
    pub fn push(&mut self, delta: &[u8]) -> Vec<Result<WireLine, LineError>> {
        let mut out = Vec::new();
        let mut rest = delta;
        while !rest.is_empty() {
            match rest.iter().position(|&b| b == b'\n') {
                Some(i) => {
                    let (head, tail) = rest.split_at(i);
                    rest = &tail[1..];
                    if self.discarding {
                        self.discarding = false;
                        continue;
                    }
                    if self.buf.len() + head.len() > self.max_line_bytes {
                        self.buf.clear();
                        out.push(Err(LineError::TooLong {
                            limit: self.max_line_bytes,
                        }));
                        continue;
                    }
                    self.buf.extend_from_slice(head);
                    let line = std::mem::take(&mut self.buf);
                    if let Some(item) = self.line(&line) {
                        out.push(item);
                    }
                }
                None => {
                    if !self.discarding {
                        if self.buf.len() + rest.len() > self.max_line_bytes {
                            self.buf.clear();
                            self.discarding = true;
                            out.push(Err(LineError::TooLong {
                                limit: self.max_line_bytes,
                            }));
                        } else {
                            self.buf.extend_from_slice(rest);
                        }
                    }
                    rest = &[];
                }
            }
        }
        out
    }

    /// Ends the turn: parses a trailing line that has no newline, if any,
    /// and resets the line state. The step count is kept.
    pub fn finish(&mut self) -> Vec<Result<WireLine, LineError>> {
        let line = std::mem::take(&mut self.buf);
        self.discarding = false;
        self.line(&line).into_iter().collect()
    }

    fn line(&mut self, raw: &[u8]) -> Option<Result<WireLine, LineError>> {
        let Ok(text) = std::str::from_utf8(raw) else {
            return Some(Err(LineError::NotUtf8));
        };
        let text = text.trim();
        if text.is_empty() || text.starts_with("```") {
            return None;
        }
        if !text.starts_with('{') {
            self.prose += 1;
            return None;
        }
        let (parsed, repaired) = match parse_line_repaired(text) {
            Ok((line, repaired)) => (Ok(line), repaired),
            Err(e) => (Err(e), false),
        };
        if repaired {
            self.repaired += 1;
        }
        if matches!(parsed, Ok(WireLine::Step(_))) {
            self.steps += 1;
            if self.steps > self.max_steps {
                return Some(Err(LineError::TooManySteps {
                    limit: self.max_steps,
                }));
            }
        }
        Some(parsed)
    }
}
