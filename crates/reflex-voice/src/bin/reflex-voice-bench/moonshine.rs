//! Moonshine v2 Medium Streaming through the official Moonshine Voice C
//! library (`libmoonshine.a` from the moonshine-ai/moonshine v0.1.6 release),
//! which runs the `.ort` models with ONNX Runtime on the CPU. Runs in this
//! process. Built only with the `moonshine` feature.
//!
//! Event mapping, to match the `Transcriber` contract:
//! - partial: the text of the lines of the current stream joined with
//!   spaces, sent when it changes;
//! - each line that becomes complete (Moonshine's own voice activity
//!   detector saw a pause) gives an end of utterance and a final with that
//!   line's text;
//! - key up stops the stream; the lines completed by the flush give their
//!   end of utterance and final, then done.

use crate::option::{Ev, SpeechOption, Usage};
use reflex_types::TranscriptUpdate;
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender};
use std::time::Instant;

const MOONSHINE_HEADER_VERSION: i32 = 30000;
const MOONSHINE_MODEL_ARCH_MEDIUM_STREAMING: u32 = 5;

#[repr(C)]
struct MoonshineOption {
    name: *const c_char,
    value: *const c_char,
}

/// Mirrors `struct transcript_line_t` in moonshine-c-api.h (header 30000).
#[repr(C)]
struct TranscriptLine {
    text: *const c_char,
    audio_data: *const f32,
    audio_data_count: usize,
    start_time: f32,
    duration: f32,
    id: u64,
    is_complete: i8,
    is_updated: i8,
    is_new: i8,
    has_text_changed: i8,
    have_speakers_changed: i8,
    speaker_spans: *const c_void,
    speaker_span_count: u64,
    last_transcription_latency_ms: u32,
    words: *const c_void,
    word_count: u64,
}

#[repr(C)]
struct Transcript {
    lines: *mut TranscriptLine,
    line_count: u64,
}

extern "C" {
    fn moonshine_get_version() -> i32;
    fn moonshine_error_to_string(error: i32) -> *const c_char;
    fn moonshine_load_transcriber_from_files(
        path: *const c_char,
        model_arch: u32,
        options: *const MoonshineOption,
        options_count: u64,
        moonshine_version: i32,
    ) -> i32;
    fn moonshine_free_transcriber(handle: i32);
    fn moonshine_create_stream(handle: i32, flags: u32) -> i32;
    fn moonshine_free_stream(handle: i32, stream: i32) -> i32;
    fn moonshine_start_stream(handle: i32, stream: i32) -> i32;
    fn moonshine_stop_stream(handle: i32, stream: i32) -> i32;
    fn moonshine_transcribe_add_audio_to_stream(
        handle: i32,
        stream: i32,
        data: *const f32,
        len: u64,
        sample_rate: i32,
        flags: u32,
    ) -> i32;
    fn moonshine_transcribe_stream(
        handle: i32,
        stream: i32,
        flags: u32,
        out: *mut *mut Transcript,
    ) -> i32;
}

fn err_text(code: i32) -> String {
    // SAFETY: moonshine_error_to_string returns a pointer to a static,
    // NUL-terminated string for any code (or NULL, which we check).
    unsafe {
        let p = moonshine_error_to_string(code);
        if p.is_null() {
            format!("moonshine error {code}")
        } else {
            format!(
                "moonshine error {code}: {}",
                CStr::from_ptr(p).to_string_lossy()
            )
        }
    }
}

/// A line as copied out of the library's transcript.
struct Line {
    id: u64,
    text: String,
    complete: bool,
}

/// Moonshine v2 Medium Streaming, English, in-process.
pub struct MoonshineStreaming {
    handle: i32,
    stream: Option<i32>,
    detail: String,
    load_ms: f64,
    tx: Sender<(Instant, Ev)>,
    rx: Option<Receiver<(Instant, Ev)>>,
    last_partial: String,
    finalized: std::collections::HashSet<u64>,
}

impl MoonshineStreaming {
    /// Loads the model files from `dir` (adapter.ort, cross_kv.ort,
    /// decoder_kv.ort, encoder.ort, frontend.model.ort,
    /// frontend.weights.ort, streaming_config.json, tokenizer.bin).
    pub fn load(dir: &Path) -> Result<Self, String> {
        if !dir.join("encoder.ort").is_file() {
            return Err(format!(
                "Moonshine model not found in {}. Run crates/reflex-voice/scripts/download-models.sh moonshine",
                dir.display()
            ));
        }
        let path = CString::new(dir.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
        // CPU only, the library's default and recommendation; stated explicitly.
        let k = CString::new("ort_providers").expect("no NUL");
        let v = CString::new("CPU").expect("no NUL");
        let opts = [MoonshineOption {
            name: k.as_ptr(),
            value: v.as_ptr(),
        }];
        let started = Instant::now();
        // SAFETY: `path`, `k` and `v` are live NUL-terminated strings for the
        // duration of the call, and `opts` points at one valid option; the
        // library copies what it keeps.
        let handle = unsafe {
            moonshine_load_transcriber_from_files(
                path.as_ptr(),
                MOONSHINE_MODEL_ARCH_MEDIUM_STREAMING,
                opts.as_ptr(),
                opts.len() as u64,
                MOONSHINE_HEADER_VERSION,
            )
        };
        if handle < 0 {
            return Err(err_text(handle));
        }
        let load_ms = started.elapsed().as_secs_f64() * 1000.0;
        // SAFETY: a plain query with no arguments.
        let version = unsafe { moonshine_get_version() };
        let (tx, rx) = std::sync::mpsc::channel();
        Ok(MoonshineStreaming {
            handle,
            stream: None,
            detail: format!(
                "Moonshine v2 Medium Streaming (English, 245M, MIT), quantized .ort from \
                 download.moonshine.ai medium-streaming-en/quantized_26_11_02, in {}; Moonshine Voice C library \
                 v0.1.6 (library version {version}), ONNX Runtime CPU provider, in-process; partials from \
                 moonshine_transcribe_stream (re-analyses at most every 200 ms of new audio), finals per \
                 completed line",
                dir.display()
            ),
            load_ms,
            tx,
            rx: Some(rx),
            last_partial: String::new(),
            finalized: Default::default(),
        })
    }

    fn transcribe(&mut self) -> Result<Vec<Line>, String> {
        let stream = self.stream.ok_or("no stream")?;
        let mut t: *mut Transcript = std::ptr::null_mut();
        // SAFETY: `t` is a valid out-pointer; on success the library points it
        // at a transcript it owns, valid until the next call on this
        // transcriber, and we copy everything out before returning.
        let rc = unsafe { moonshine_transcribe_stream(self.handle, stream, 0, &mut t) };
        if rc != 0 {
            return Err(err_text(rc));
        }
        if t.is_null() {
            return Ok(Vec::new());
        }
        // SAFETY: `t` is non-null and points at the library's transcript; its
        // `lines` array holds `line_count` initialized entries, and each
        // `text` is NUL-terminated UTF-8 or NULL. Nothing is retained.
        unsafe {
            let tr = &*t;
            if tr.lines.is_null() || tr.line_count == 0 {
                return Ok(Vec::new());
            }
            let lines = std::slice::from_raw_parts(tr.lines, tr.line_count as usize);
            Ok(lines
                .iter()
                .map(|l| Line {
                    id: l.id,
                    text: if l.text.is_null() {
                        String::new()
                    } else {
                        CStr::from_ptr(l.text).to_string_lossy().trim().to_string()
                    },
                    complete: l.is_complete != 0,
                })
                .collect())
        }
    }

    fn emit(&mut self, lines: &[Line]) {
        let now = Instant::now();
        let partial = lines
            .iter()
            .map(|l| l.text.as_str())
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if !partial.is_empty() && partial != self.last_partial {
            self.last_partial = partial.clone();
            let _ = self
                .tx
                .send((now, Ev::Transcript(TranscriptUpdate::Partial(partial))));
        }
        for l in lines {
            if l.complete && self.finalized.insert(l.id) {
                let _ = self
                    .tx
                    .send((now, Ev::Transcript(TranscriptUpdate::EndOfUtterance)));
                let _ = self.tx.send((
                    now,
                    Ev::Transcript(TranscriptUpdate::final_text(l.text.clone())),
                ));
            }
        }
    }

    fn free_stream(&mut self) {
        if let Some(s) = self.stream.take() {
            // SAFETY: `s` is a stream handle created on this transcriber and
            // not yet freed; we drop our copy here.
            unsafe {
                moonshine_free_stream(self.handle, s);
            }
        }
    }
}

impl SpeechOption for MoonshineStreaming {
    fn name(&self) -> &str {
        "moonshine"
    }
    fn detail(&self) -> String {
        self.detail.clone()
    }
    fn load_ms(&self) -> f64 {
        self.load_ms
    }
    fn events(&mut self) -> Receiver<(Instant, Ev)> {
        self.rx.take().expect("events() is called once")
    }
    fn begin(&mut self) -> Result<(), String> {
        self.free_stream();
        // SAFETY: `self.handle` is a live transcriber handle.
        let s = unsafe { moonshine_create_stream(self.handle, 0) };
        if s < 0 {
            return Err(err_text(s));
        }
        self.stream = Some(s);
        // SAFETY: `s` was just created on this transcriber.
        let rc = unsafe { moonshine_start_stream(self.handle, s) };
        if rc != 0 {
            return Err(err_text(rc));
        }
        self.last_partial.clear();
        self.finalized.clear();
        Ok(())
    }
    fn push_audio(&mut self, samples: &[f32]) -> Result<(), String> {
        let s = self.stream.ok_or("no stream")?;
        // SAFETY: `samples` is a live slice of `samples.len()` f32s; the
        // library copies the audio into its own buffer.
        let rc = unsafe {
            moonshine_transcribe_add_audio_to_stream(
                self.handle,
                s,
                samples.as_ptr(),
                samples.len() as u64,
                16_000,
                0,
            )
        };
        if rc != 0 {
            return Err(err_text(rc));
        }
        let lines = self.transcribe()?;
        self.emit(&lines);
        Ok(())
    }
    fn end(&mut self) -> Result<(), String> {
        let s = self.stream.ok_or("no stream")?;
        // SAFETY: `s` is a started stream on this transcriber.
        let rc = unsafe { moonshine_stop_stream(self.handle, s) };
        if rc != 0 {
            return Err(err_text(rc));
        }
        let lines = self.transcribe()?;
        self.emit(&lines);
        // A stream with speech but no completed line still owes a final.
        if self.finalized.is_empty() {
            let now = Instant::now();
            let _ = self
                .tx
                .send((now, Ev::Transcript(TranscriptUpdate::EndOfUtterance)));
            let _ = self.tx.send((
                now,
                Ev::Transcript(TranscriptUpdate::final_text(String::new())),
            ));
        }
        self.free_stream();
        let _ = self.tx.send((Instant::now(), Ev::Done));
        Ok(())
    }
    fn request_usage(&mut self) -> bool {
        let u: Usage = crate::usage::self_usage();
        self.tx.send((Instant::now(), Ev::Usage(u))).is_ok()
    }
    fn usage_scope(&self) -> &'static str {
        "reflex-voice-bench process (Moonshine runs in-process; includes the benchmark's own small overhead)"
    }
}

impl Drop for MoonshineStreaming {
    fn drop(&mut self) {
        self.free_stream();
        // SAFETY: `self.handle` is a live transcriber handle, freed once here.
        // Freeing before exit also avoids a crash in the library's static
        // destructors seen when a loaded transcriber is left at process exit.
        unsafe { moonshine_free_transcriber(self.handle) };
    }
}
