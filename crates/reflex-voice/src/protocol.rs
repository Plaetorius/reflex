//! The pipe protocol between this crate and its speech helper process.
//!
//! The full description is at the top of
//! `swift/Sources/ReflexVoiceCoreML.swift`. In short: the library writes binary
//! frames `[tag u8][len u32 LE][payload]` to the helper's stdin, and the helper
//! writes one JSON object per line to its stdout. The fake helper
//! (`reflex-voice-fake-helper`) speaks the same protocol for tests.

use base64::Engine as _;
use reflex_types::{UtteranceSound, WordSound};

/// Begin an utterance fed through [`AUDIO`] frames. Payload: empty, or the
/// Unix ms of the first sample as a little-endian `u64`.
pub const BEGIN: u8 = b'B';
/// Audio: little-endian `f32` samples, 16 kHz mono, in `[-1, 1]`.
pub const AUDIO: u8 = b'A';
/// End of fed audio (key up).
pub const END: u8 = b'E';
/// Open the default microphone and begin an utterance (key down).
pub const MIC_START: u8 = b'M';
/// Key up: end the utterance and close the microphone. Payload: empty, or
/// a `u32` little-endian release tail in ms: keep capturing that long after
/// key up unless speech has already ended (the helper decides, and reports
/// it in a `tail` line). A tail of 0 during an earlier tail cuts it now.
pub const MIC_STOP: u8 = b'S';
/// Fed audio only: the caller released the key and offers to keep feeding a
/// release tail. Payload: `u32` little-endian ms. The helper answers with a
/// `tail` line: how much to feed before [`END`] (0: end now).
pub const TAIL: u8 = b'T';
/// The caller's phrases (app names, routine triggers): a UTF-8 JSON array of
/// strings. Replaces the previous list. Each final is scored against them.
pub const PHRASES: u8 = b'P';
/// Context phrases (for example yes/no while a prompt is open): a UTF-8
/// JSON array of strings, compared together with [`PHRASES`] until replaced.
pub const CONTEXT: u8 = b'C';
/// Front-app phrases (the commands about the frontmost app): a UTF-8 JSON
/// array of strings, compared together with [`PHRASES`] and preferred a
/// little more, until replaced.
pub const FRONT: u8 = b'F';
/// Ask for a usage line.
pub const USAGE: u8 = b'U';
/// Quit.
pub const QUIT: u8 = b'Q';

/// Encodes one frame.
pub fn frame(tag: u8, payload: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(5 + payload.len());
    v.push(tag);
    v.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    v.extend_from_slice(payload);
    v
}

/// Encodes an [`AUDIO`] frame.
pub fn audio_frame(samples: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(samples.len() * 4);
    for s in samples {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    frame(AUDIO, &bytes)
}

/// Microphone permission as the helper reads it from macOS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicPermission {
    /// The helper has not reported it yet.
    Unknown,
    /// Granted.
    Authorized,
    /// Never asked. The first key down asks.
    NotDetermined,
    /// Refused by the user.
    Denied,
    /// Blocked by policy.
    Restricted,
}

impl MicPermission {
    fn parse(s: &str) -> Self {
        match s {
            "authorized" => Self::Authorized,
            "not_determined" => Self::NotDetermined,
            "denied" => Self::Denied,
            "restricted" => Self::Restricted,
            _ => Self::Unknown,
        }
    }
}

/// Where the audio of one microphone press went, measured by the helper
/// (the `capture` line). Times in ms.
#[derive(Debug, Clone, PartialEq)]
pub struct CaptureTiming {
    /// From key down (the helper receiving it) to the capture time of the
    /// first sample delivered. `None` when no audio arrived.
    pub first_sample_ms: Option<f64>,
    /// Time `engine.start()` took.
    pub start_ms: f64,
    /// Whether the audio engine was prepared before the key went down.
    pub prepared: bool,
    /// From key down to key up. `None` if the press ended otherwise.
    pub held_ms: Option<f64>,
    /// How far past key up the delivered audio reaches; about 0 when the
    /// buffer holding key up arrived (the audio after key up is cut).
    pub tail_ms: Option<f64>,
    /// Whether the buffer holding key up arrived before the helper gave up.
    pub tail_complete: bool,
    /// The release tail granted at key up, in ms (see [`MIC_STOP`]); `None`
    /// from a helper without release tails.
    pub release_tail_ms: Option<u32>,
}

impl std::fmt::Display for CaptureTiming {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ms = |x: Option<f64>| x.map_or("none".to_string(), |v| format!("{v:.0} ms"));
        write!(
            f,
            "key down to first captured sample {} (engine start {:.0} ms, {}); audio after key up {}{}{}",
            ms(self.first_sample_ms),
            self.start_ms,
            if self.prepared {
                "engine prepared ahead"
            } else {
                "engine made at key down"
            },
            ms(self.tail_ms),
            match self.release_tail_ms {
                Some(t) => format!(" (release tail {t} ms)"),
                None => String::new(),
            },
            if self.tail_complete {
                ""
            } else {
                ", key-up buffer not seen"
            }
        )
    }
}

/// How a final compared with the caller's phrases (the `hypotheses` line,
/// sent just before the final when phrases are set).
#[derive(Debug, Clone, PartialEq)]
pub struct Hypotheses {
    /// The final model's own (greedy) transcript.
    pub heard: String,
    /// The phrase that replaced it in the final, if one did.
    pub chosen: Option<String>,
    /// The best phrases, best first, with their score: the log-probability of
    /// the audio under the phrase minus that under the heard transcript (0 or
    /// more: at least as likely as what was heard).
    pub candidates: Vec<(String, f32)>,
    /// Time the helper spent on the phrases for this final, in all.
    pub compute_ms: f64,
    /// Of which: the encoder pass (0 when no phrase was close enough to
    /// need it) and the search.
    pub encode_ms: f64,
    /// See `encode_ms`.
    pub search_ms: f64,
    /// Why the library refused the helper's chosen phrase
    /// ([`crate::phrase_guard`]); `chosen` is then `None`.
    pub refused: Option<String>,
    /// How far the best phrase's score led the next one (log-probability),
    /// when two or more were scored.
    pub lead: Option<f32>,
    /// Short-utterance mode applied to this final (see the README).
    pub short: bool,
    /// Short-utterance mode found no phrase clearly best: the text is the
    /// plain transcript and deserves little trust.
    pub low_confidence: bool,
}

/// One line from the helper.
#[derive(Debug, Clone, PartialEq)]
pub enum HelperLine {
    /// Models are loaded.
    Ready {
        /// Load time the helper measured.
        load_ms: u64,
    },
    /// Microphone permission status.
    Mic(MicPermission),
    /// The utterance so far.
    Partial {
        /// Text.
        text: String,
        /// End of the audio it reflects, if the helper said.
        at_unix_ms: Option<u64>,
    },
    /// End of utterance.
    Eou {
        /// End of the audio it reflects, if the helper said.
        at_unix_ms: Option<u64>,
    },
    /// Final transcript of the segment that just ended.
    Final {
        /// Text: a phrase of the caller's, or what was heard.
        text: String,
        /// End of the audio it reflects, if the helper said.
        at_unix_ms: Option<u64>,
        /// What the models heard, before any phrase replaced it (the final
        /// model's transcript, or the streaming partial when that was
        /// empty). `None` from a helper that does not say.
        heard: Option<String>,
        /// The streaming model's last partial of the segment, if sent.
        partial: Option<String>,
        /// Audio of the press up to the end of this segment, in ms. `None`
        /// from a helper that does not say.
        audio_ms: Option<u32>,
    },
    /// The audio of the held utterance.
    Clip {
        /// Unix ms of the first sample.
        started_unix_ms: u64,
        /// 16 kHz mono samples.
        samples: Vec<i16>,
    },
    /// All events of the utterance were sent.
    Done,
    /// The pooled encoder vectors of the key press that just finished. One
    /// per press in live mode. `None` when there was nothing to pool or the
    /// computation failed (`error` then says why).
    Sound {
        /// The vectors.
        sound: Option<UtteranceSound>,
        /// Time the helper spent computing them.
        compute_ms: f64,
        /// Why there are none, if it failed.
        error: Option<String>,
    },
    /// The final that follows, compared with the caller's phrases.
    Hypotheses(Hypotheses),
    /// A phrase list is in use from now on.
    PhrasesReady {
        /// Phrases in the list.
        count: usize,
        /// Time the helper took to prepare them.
        build_ms: f64,
    },
    /// Capture timing of the microphone press that just ended, before its
    /// clip.
    Capture(CaptureTiming),
    /// The release tail granted at key up: capture goes on this long after
    /// key up (0: speech had ended, none).
    Tail {
        /// Milliseconds.
        ms: u32,
    },
    /// Something failed.
    Error {
        /// `not_permitted`, `no_input`, `load`, `runtime`, or empty.
        kind: String,
        /// What failed.
        message: String,
    },
    /// Diagnostics or usage lines, which the library ignores.
    Other(serde_json::Value),
}

/// Parses one line. A line that is not a JSON object with a known `ev` is an
/// error, so a protocol mismatch is loud.
pub fn parse_line(line: &str) -> Result<HelperLine, String> {
    let v: serde_json::Value = serde_json::from_str(line)
        .map_err(|e| format!("helper sent a non-JSON line {line:?}: {e}"))?;
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let at = v.get("at_unix_ms").and_then(|x| x.as_u64());
    Ok(match v.get("ev").and_then(|e| e.as_str()) {
        Some("ready") => HelperLine::Ready {
            load_ms: v.get("load_ms").and_then(|x| x.as_u64()).unwrap_or(0),
        },
        Some("mic") => HelperLine::Mic(MicPermission::parse(&s("status"))),
        Some("partial") => HelperLine::Partial {
            text: s("text"),
            at_unix_ms: at,
        },
        Some("eou") => HelperLine::Eou { at_unix_ms: at },
        Some("final") => HelperLine::Final {
            text: s("text"),
            at_unix_ms: at,
            heard: v.get("heard").and_then(|x| x.as_str()).map(str::to_string),
            partial: v
                .get("partial")
                .and_then(|x| x.as_str())
                .map(str::to_string),
            audio_ms: v
                .get("audio_ms")
                .and_then(|x| x.as_f64())
                .map(|x| x.clamp(0.0, f64::from(u32::MAX)) as u32),
        },
        Some("clip") => {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(s("pcm16"))
                .map_err(|e| format!("helper sent a bad clip: {e}"))?;
            HelperLine::Clip {
                started_unix_ms: v
                    .get("started_unix_ms")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(0),
                samples: bytes
                    .chunks_exact(2)
                    .map(|b| i16::from_le_bytes([b[0], b[1]]))
                    .collect(),
            }
        }
        Some("done") => HelperLine::Done,
        Some("tail") => HelperLine::Tail {
            ms: v
                .get("ms")
                .and_then(|x| x.as_u64())
                .unwrap_or(0)
                .min(10_000) as u32,
        },
        Some("sound") => parse_sound(&v)?,
        Some("hypotheses") => HelperLine::Hypotheses(Hypotheses {
            heard: s("heard"),
            chosen: v.get("chosen").and_then(|x| x.as_str()).map(str::to_string),
            candidates: v
                .get("candidates")
                .and_then(|c| c.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|c| {
                            Some((
                                c.get("text")?.as_str()?.to_string(),
                                c.get("score")?.as_f64()? as f32,
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default(),
            compute_ms: v.get("compute_ms").and_then(|x| x.as_f64()).unwrap_or(0.0),
            encode_ms: v.get("encode_ms").and_then(|x| x.as_f64()).unwrap_or(0.0),
            search_ms: v.get("search_ms").and_then(|x| x.as_f64()).unwrap_or(0.0),
            refused: None,
            lead: v.get("lead").and_then(|x| x.as_f64()).map(|x| x as f32),
            short: v.get("short").and_then(|x| x.as_bool()).unwrap_or(false),
            low_confidence: v
                .get("low_confidence")
                .and_then(|x| x.as_bool())
                .unwrap_or(false),
        }),
        Some("phrases") => HelperLine::PhrasesReady {
            count: v.get("count").and_then(|x| x.as_u64()).unwrap_or(0) as usize,
            build_ms: v.get("build_ms").and_then(|x| x.as_f64()).unwrap_or(0.0),
        },
        Some("capture") => {
            let f = |k: &str| v.get(k).and_then(|x| x.as_f64());
            let b = |k: &str| v.get(k).and_then(|x| x.as_bool()).unwrap_or(false);
            HelperLine::Capture(CaptureTiming {
                first_sample_ms: f("first_sample_ms"),
                start_ms: f("start_ms").unwrap_or(0.0),
                prepared: b("prepared"),
                held_ms: f("held_ms"),
                tail_ms: f("tail_ms"),
                tail_complete: b("tail_complete"),
                release_tail_ms: v
                    .get("release_tail_ms")
                    .and_then(|x| x.as_u64())
                    .map(|x| x.min(10_000) as u32),
            })
        }
        Some("error") => HelperLine::Error {
            kind: s("kind"),
            message: s("message"),
        },
        Some("trace" | "usage") => HelperLine::Other(v),
        _ => return Err(format!("helper sent an unknown line {line:?}")),
    })
}

fn floats(v: Option<&serde_json::Value>) -> Option<Vec<f32>> {
    v?.as_array()?
        .iter()
        .map(|x| x.as_f64().map(|f| f as f32))
        .collect()
}

fn parse_sound(v: &serde_json::Value) -> Result<HelperLine, String> {
    let compute_ms = v.get("compute_ms").and_then(|x| x.as_f64()).unwrap_or(0.0);
    let error = v.get("error").and_then(|x| x.as_str()).map(String::from);
    let Some(utterance) = floats(v.get("utterance")) else {
        return Ok(HelperLine::Sound {
            sound: None,
            compute_ms,
            error,
        });
    };
    let mut words = Vec::new();
    for w in v
        .get("words")
        .and_then(|x| x.as_array())
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        let ms = |k: &str| {
            w.get(k)
                .and_then(|x| x.as_u64())
                .map(|x| u32::try_from(x).unwrap_or(u32::MAX))
                .ok_or_else(|| format!("helper sent a sound word without {k}"))
        };
        words.push(WordSound {
            word: w
                .get("word")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string(),
            start_ms: ms("start_ms")?,
            end_ms: ms("end_ms")?,
            vector: floats(w.get("vector")).ok_or("helper sent a sound word without a vector")?,
        });
    }
    Ok(HelperLine::Sound {
        sound: Some(UtteranceSound {
            encoder: v
                .get("encoder")
                .and_then(|x| x.as_str())
                .unwrap_or("unknown")
                .to_string(),
            utterance,
            words,
        }),
        compute_ms,
        error,
    })
}

/// Encodes 16-bit samples the way the helper sends a clip. Used by the fake
/// helper.
pub fn encode_pcm16(samples: &[i16]) -> String {
    let mut bytes = Vec::with_capacity(samples.len() * 2);
    for s in samples {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_tag_len_payload() {
        assert_eq!(frame(BEGIN, &[]), vec![b'B', 0, 0, 0, 0]);
        assert_eq!(frame(AUDIO, &[1, 2, 3]), vec![b'A', 3, 0, 0, 0, 1, 2, 3]);
        let a = audio_frame(&[1.0]);
        assert_eq!(&a[..5], &[b'A', 4, 0, 0, 0]);
        assert_eq!(f32::from_le_bytes([a[5], a[6], a[7], a[8]]), 1.0);
    }

    #[test]
    fn parses_lines() {
        assert_eq!(
            parse_line(r#"{"ev":"ready","load_ms":256}"#),
            Ok(HelperLine::Ready { load_ms: 256 })
        );
        assert_eq!(
            parse_line(r#"{"ev":"mic","status":"denied"}"#),
            Ok(HelperLine::Mic(MicPermission::Denied))
        );
        assert_eq!(
            parse_line(r#"{"ev":"partial","text":"open sl","at_unix_ms":5}"#),
            Ok(HelperLine::Partial {
                text: "open sl".into(),
                at_unix_ms: Some(5)
            })
        );
        assert_eq!(
            parse_line(r#"{"ev":"eou"}"#),
            Ok(HelperLine::Eou { at_unix_ms: None })
        );
        assert_eq!(
            parse_line(r#"{"ev":"error","kind":"not_permitted","message":"no"}"#),
            Ok(HelperLine::Error {
                kind: "not_permitted".into(),
                message: "no".into()
            })
        );
        let fin = |line: &str| match parse_line(line) {
            Ok(HelperLine::Final { text, audio_ms, .. }) => (text, audio_ms),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            fin(r#"{"ev":"final","text":"back","audio_ms":640}"#),
            ("back".into(), Some(640))
        );
        // A helper from before `audio_ms`: unknown.
        assert_eq!(
            fin(r#"{"ev":"final","text":"back"}"#),
            ("back".into(), None)
        );
        assert!(matches!(
            parse_line(r#"{"ev":"trace","audio_ms":1}"#),
            Ok(HelperLine::Other(_))
        ));
        assert!(parse_line("garbage").is_err());
        assert!(parse_line(r#"{"ev":"what"}"#).is_err());
    }

    #[test]
    fn parses_sound() {
        let line = r#"{"ev":"sound","encoder":"e1","utterance":[0.5,1],"compute_ms":12.5,
            "words":[{"word":"open","start_ms":0,"end_ms":320,"vector":[1,0]}]}"#
            .replace('\n', "");
        assert_eq!(
            parse_line(&line),
            Ok(HelperLine::Sound {
                sound: Some(UtteranceSound {
                    encoder: "e1".into(),
                    utterance: vec![0.5, 1.0],
                    words: vec![WordSound {
                        word: "open".into(),
                        start_ms: 0,
                        end_ms: 320,
                        vector: vec![1.0, 0.0]
                    }]
                }),
                compute_ms: 12.5,
                error: None
            })
        );
        assert_eq!(
            parse_line(r#"{"ev":"sound","encoder":"e1","compute_ms":0}"#),
            Ok(HelperLine::Sound {
                sound: None,
                compute_ms: 0.0,
                error: None
            })
        );
    }

    #[test]
    fn clip_round_trips() {
        let samples = vec![0i16, 1, -1, i16::MAX, i16::MIN];
        let line = format!(
            r#"{{"ev":"clip","started_unix_ms":7,"pcm16":"{}"}}"#,
            encode_pcm16(&samples)
        );
        assert_eq!(
            parse_line(&line),
            Ok(HelperLine::Clip {
                started_unix_ms: 7,
                samples
            })
        );
    }

    #[test]
    fn capture_line() {
        let l = parse_line(
            r#"{"ev":"capture","first_sample_ms":42.5,"start_ms":30,"prepared":true,"held_ms":900,"tail_ms":0.4,"tail_complete":true}"#,
        )
        .unwrap();
        let HelperLine::Capture(c) = l else {
            panic!("{l:?}")
        };
        assert_eq!(c.first_sample_ms, Some(42.5));
        assert_eq!(c.held_ms, Some(900.0));
        assert!(c.prepared && c.tail_complete);
        assert_eq!(
            c.to_string(),
            "key down to first captured sample 42 ms (engine start 30 ms, engine prepared ahead); audio after key up 0 ms"
        );
        let l = parse_line(r#"{"ev":"capture","start_ms":5,"prepared":false}"#).unwrap();
        let HelperLine::Capture(c) = l else {
            panic!("{l:?}")
        };
        assert_eq!(c.first_sample_ms, None);
        assert!(c.to_string().ends_with("key-up buffer not seen"), "{c}");
    }

    #[test]
    fn hypotheses_line() {
        let l = parse_line(
            r#"{"ev":"hypotheses","heard":"Close slog.","chosen":"close Slack","candidates":[{"text":"close Slack","score":1.5},{"text":"close Safari","score":-7}],"compute_ms":12}"#,
        )
        .unwrap();
        let HelperLine::Hypotheses(h) = l else {
            panic!("{l:?}")
        };
        assert_eq!(h.heard, "Close slog.");
        assert_eq!(h.chosen.as_deref(), Some("close Slack"));
        assert_eq!(h.candidates[1], ("close Safari".to_string(), -7.0));
        assert_eq!((h.lead, h.short, h.low_confidence), (None, false, false));
        let l = parse_line(
            r#"{"ev":"hypotheses","heard":"Back.","candidates":[],"lead":1.5,"short":true,"low_confidence":true}"#,
        )
        .unwrap();
        let HelperLine::Hypotheses(h) = l else {
            panic!("{l:?}")
        };
        assert_eq!((h.lead, h.short, h.low_confidence), (Some(1.5), true, true));
    }

    #[test]
    fn tail_line() {
        assert_eq!(
            parse_line(r#"{"ev":"tail","ms":250}"#),
            Ok(HelperLine::Tail { ms: 250 })
        );
        assert_eq!(
            parse_line(r#"{"ev":"tail","ms":0}"#),
            Ok(HelperLine::Tail { ms: 0 })
        );
    }
}
