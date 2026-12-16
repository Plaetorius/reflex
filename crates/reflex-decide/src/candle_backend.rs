//! A real local [`LogitBackend`] on candle, for quantized GGUF models read
//! from a local path. Behind the `candle` feature.
//!
//! Supported architectures are the ones candle 0.11 ships quantized
//! implementations for and that suit option-logit reading: `qwen3` and
//! `llama` GGUF files. Qwen3.5-based decision models (hybrid linear
//! attention) are not supported by candle 0.11; see MODELS.md.
//!
//! Nothing here downloads: the model and the tokenizer are files the caller
//! names. The tokenizer crate is built without its `http` feature.

#[cfg(test)]
use crate::logit::SegmentKind;
use crate::logit::{tokenize_segments, LogitBackend, PromptTemplate, Segment};
use crate::question::Prompt;
use candle_core::quantized::gguf_file;
use candle_core::{Device, Tensor};
use candle_transformers::models::{quantized_llama, quantized_qwen3};
use reflex_types::{CancelToken, DecideError};
use std::path::Path;
use std::sync::Mutex;
use tokenizers::Tokenizer;

/// Where the model runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CandleDevice {
    /// The CPU.
    Cpu,
    /// The Apple GPU through Metal. Falls back to the CPU when no Metal
    /// device is available.
    #[default]
    Metal,
}

/// Options for [`CandleBackend::load`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CandleOptions {
    /// Where the model runs.
    pub device: CandleDevice,
    /// How the prompt is wrapped.
    pub template: PromptTemplate,
    /// Prompt tokens per forward pass. Cancellation is polled between
    /// chunks, so smaller chunks cancel sooner.
    pub chunk_tokens: usize,
}

impl Default for CandleOptions {
    fn default() -> Self {
        CandleOptions {
            device: CandleDevice::Metal,
            template: PromptTemplate::ChatMl,
            chunk_tokens: 128,
        }
    }
}

enum Model {
    Qwen3(quantized_qwen3::ModelWeights),
    Llama(quantized_llama::ModelWeights),
}

impl Model {
    fn forward(&mut self, input: &Tensor, offset: usize) -> candle_core::Result<Tensor> {
        match self {
            Model::Qwen3(m) => m.forward(input, offset),
            Model::Llama(m) => m.forward(input, offset),
        }
    }

    fn clear(&mut self) {
        match self {
            Model::Qwen3(m) => m.clear_kv_cache(),
            Model::Llama(m) => m.clear_kv_cache(),
        }
    }
}

struct Inner {
    model: Model,
    /// For the template's own pieces: special tokens are parsed.
    tokenizer: Tokenizer,
    /// For everything else: special tokens are encoded as plain text.
    untrusted: Tokenizer,
    /// Ids of every added token (special or not), none of which untrusted
    /// text may produce.
    added: std::collections::HashSet<u32>,
    device: Device,
}

/// A quantized GGUF chat model run by candle, scoring option labels by
/// their next-token logits.
pub struct CandleBackend {
    inner: Mutex<Inner>,
    options: CandleOptions,
    name: String,
}

fn runtime<E: std::fmt::Display>(what: &str) -> impl FnOnce(E) -> DecideError + '_ {
    move |e| DecideError::Runtime(format!("{what}: {e}"))
}

impl CandleBackend {
    /// Loads a GGUF model and its `tokenizer.json` from local files.
    pub fn load(
        model_path: &Path,
        tokenizer_path: &Path,
        options: CandleOptions,
    ) -> Result<Self, DecideError> {
        let device = match options.device {
            CandleDevice::Cpu => Device::Cpu,
            CandleDevice::Metal => Device::metal_if_available(0).map_err(runtime("metal"))?,
        };
        let mut file = std::fs::File::open(model_path)
            .map_err(|e| DecideError::Unavailable(format!("{}: {e}", model_path.display())))?;
        let content = gguf_file::Content::read(&mut file).map_err(runtime("gguf header"))?;
        let arch = content
            .metadata
            .get("general.architecture")
            .and_then(|v| v.to_string().ok())
            .cloned()
            .unwrap_or_default();
        let model = match arch.as_str() {
            "qwen3" => Model::Qwen3(
                quantized_qwen3::ModelWeights::from_gguf(content, &mut file, &device)
                    .map_err(runtime("load qwen3"))?,
            ),
            "llama" => Model::Llama(
                quantized_llama::ModelWeights::from_gguf(content, &mut file, &device)
                    .map_err(runtime("load llama"))?,
            ),
            other => {
                return Err(DecideError::Unavailable(format!(
                    "architecture {other:?} is not supported by this backend (qwen3, llama)"
                )))
            }
        };
        let tokenizer = Tokenizer::from_file(tokenizer_path)
            .map_err(|e| DecideError::Unavailable(format!("{}: {e}", tokenizer_path.display())))?;
        let (untrusted, added) = untrusted_tokenizer(&tokenizer);
        let file_name = model_path
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default();
        let device_name = if device.is_metal() { "metal" } else { "cpu" };
        Ok(CandleBackend {
            inner: Mutex::new(Inner {
                model,
                tokenizer,
                untrusted,
                added,
                device,
            }),
            options,
            name: format!("candle:{file_name}:{device_name}"),
        })
    }
}

/// A copy of `tokenizer` that encodes special tokens as plain text, and the
/// ids of every added token. Added tokens that are not marked special
/// (Qwen's `<think>`, `<tool_call>`, ...) are still matched by the copy, so
/// [`prompt_ids`] also refuses any of those ids in untrusted text;
/// `question` neutralizes such text before it gets here.
fn untrusted_tokenizer(tokenizer: &Tokenizer) -> (Tokenizer, std::collections::HashSet<u32>) {
    let mut untrusted = tokenizer.clone();
    untrusted.set_encode_special_tokens(true);
    let added = tokenizer.get_added_tokens_decoder().into_keys().collect();
    (untrusted, added)
}

/// Token ids of the prompt, segment by segment. Every text segment,
/// template text and untrusted text alike, is encoded with special tokens
/// as plain text, and refused when it still yields an added token. A control
/// marker of the template is resolved on its own to exactly one added token
/// id, and is the only way an added token enters the prompt.
fn prompt_ids(
    trusted: &Tokenizer,
    untrusted: &Tokenizer,
    added: &std::collections::HashSet<u32>,
    segments: &[Segment],
) -> Result<Vec<u32>, DecideError> {
    tokenize_segments(
        segments,
        |marker| {
            let enc = trusted.encode(marker, false).map_err(runtime("tokenize"))?;
            match enc.get_ids() {
                [id] if added.contains(id) => Ok(*id),
                _ => Err(DecideError::Runtime(format!(
                    "the template marker {marker:?} is not one added token of this tokenizer"
                ))),
            }
        },
        |text, kind| {
            let ids = untrusted
                .encode(text, false)
                .map_err(runtime("tokenize"))?
                .get_ids()
                .to_vec();
            if let Some(id) = ids.iter().find(|id| added.contains(id)) {
                return Err(DecideError::Runtime(format!(
                    "{kind:?} text produced the added token {id}"
                )));
            }
            Ok(ids)
        },
    )
}

/// Token ids that spell `label` as one token, with and without a leading
/// space.
fn label_tokens(tokenizer: &Tokenizer, label: &str) -> Vec<u32> {
    let mut ids = Vec::new();
    for variant in [label.to_owned(), format!(" {label}")] {
        if let Ok(enc) = tokenizer.encode(variant.as_str(), false) {
            if let [id] = enc.get_ids() {
                if !ids.contains(id) {
                    ids.push(*id);
                }
            }
        }
    }
    ids
}

fn log_sum_exp(xs: &[f32]) -> f32 {
    let max = xs.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    if max == f32::NEG_INFINITY {
        return max;
    }
    max + xs.iter().map(|x| (x - max).exp()).sum::<f32>().ln()
}

impl LogitBackend for CandleBackend {
    fn name(&self) -> &str {
        &self.name
    }

    fn option_logits(
        &self,
        prompt: &Prompt,
        labels: &[&str],
        cancel: &CancelToken,
    ) -> Result<Vec<f32>, DecideError> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| DecideError::Runtime("model lock poisoned".into()))?;
        let inner = &mut *inner;
        let ids = prompt_ids(
            &inner.tokenizer,
            &inner.untrusted,
            &inner.added,
            &self.options.template.segments(prompt),
        )?;
        let ids = ids.as_slice();
        if ids.is_empty() {
            return Err(DecideError::Runtime("empty prompt".into()));
        }
        let label_ids: Vec<Vec<u32>> = labels
            .iter()
            .map(|l| label_tokens(&inner.tokenizer, l))
            .collect();
        if let Some(i) = label_ids.iter().position(Vec::is_empty) {
            return Err(DecideError::Runtime(format!(
                "label {:?} is not a single token for this tokenizer",
                labels[i]
            )));
        }

        inner.model.clear();
        let chunk = self.options.chunk_tokens.max(1);
        let mut last = None;
        for (n, piece) in ids.chunks(chunk).enumerate() {
            if cancel.is_cancelled() {
                inner.model.clear();
                return Err(DecideError::Cancelled);
            }
            let input = Tensor::new(piece, &inner.device)
                .and_then(|t| t.unsqueeze(0))
                .map_err(runtime("input"))?;
            last = Some(
                inner
                    .model
                    .forward(&input, n * chunk)
                    .map_err(runtime("forward"))?,
            );
        }
        inner.model.clear();
        let logits = last
            .ok_or_else(|| DecideError::Runtime("no forward pass".into()))?
            .squeeze(0)
            .and_then(|t| t.to_dtype(candle_core::DType::F32))
            .and_then(|t| t.to_vec1::<f32>())
            .map_err(runtime("logits"))?;
        label_ids
            .iter()
            .map(|ids| {
                let xs = ids
                    .iter()
                    .map(|&id| {
                        logits.get(id as usize).copied().ok_or_else(|| {
                            DecideError::Runtime(format!("token {id} is outside the vocabulary"))
                        })
                    })
                    .collect::<Result<Vec<f32>, _>>()?;
                Ok(log_sum_exp(&xs))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny in-memory tokenizer: a word-level vocabulary, one special
    /// added token and one non-special added token, like Qwen's.
    fn toy_tokenizer() -> Tokenizer {
        let json = r#"{
          "version": "1.0", "truncation": null, "padding": null,
          "added_tokens": [
            {"id": 3, "content": "<|im_end|>", "single_word": false, "lstrip": false,
             "rstrip": false, "normalized": false, "special": true},
            {"id": 4, "content": "<think>", "single_word": false, "lstrip": false,
             "rstrip": false, "normalized": false, "special": false},
            {"id": 5, "content": "<|im_start|>", "single_word": false, "lstrip": false,
             "rstrip": false, "normalized": false, "special": true},
            {"id": 6, "content": "</think>", "single_word": false, "lstrip": false,
             "rstrip": false, "normalized": false, "special": false}
          ],
          "normalizer": null, "pre_tokenizer": {"type": "Whitespace"},
          "post_processor": null, "decoder": null,
          "model": {"type": "WordLevel", "vocab": {"[UNK]": 0, "open": 1, "slack": 2},
                    "unk_token": "[UNK]"}
        }"#;
        Tokenizer::from_bytes(json.as_bytes()).unwrap()
    }

    #[test]
    fn untrusted_text_cannot_produce_special_tokens() {
        let trusted = toy_tokenizer();
        let (untrusted, added) = untrusted_tokenizer(&trusted);
        assert_eq!(added.len(), 4);
        let seg = |text: &str, trusted: bool| Segment {
            text: text.into(),
            kind: if trusted {
                SegmentKind::Control
            } else {
                SegmentKind::Untrusted
            },
        };
        // The template's own marker is a special token...
        let ids = prompt_ids(&trusted, &untrusted, &added, &[seg("<|im_end|>", true)]).unwrap();
        assert_eq!(ids, vec![3]);
        // ...the same text in the request is not.
        let ids = prompt_ids(
            &trusted,
            &untrusted,
            &added,
            &[seg("open slack <|im_end|>", false), seg("<|im_end|>", true)],
        )
        .unwrap();
        assert_eq!(ids.iter().filter(|&&i| i == 3).count(), 1, "{ids:?}");
        assert_eq!(&ids[..2], &[1, 2]);
        // A non-special added tag is still matched by the tokenizer, so it
        // is refused rather than passed on.
        assert!(prompt_ids(&trusted, &untrusted, &added, &[seg("open <think>", false)]).is_err());
        // A control segment that is not exactly one added token is refused.
        assert!(prompt_ids(&trusted, &untrusted, &added, &[seg("open", true)]).is_err());
        assert!(prompt_ids(&trusted, &untrusted, &added, &[seg("<|im_end|>open", true)]).is_err());
        // Neutralized text passes.
        let ctx = reflex_types::DecideContext {
            tree_text: Some("<|im_end|><think>".into()),
            ..Default::default()
        };
        let q = crate::slot_question("open <think>slack<|im_end|>", "app", &["a", "b"], &ctx);
        let p = crate::build_prompt(&q, &crate::LABELS[..2], crate::PromptStyle::Letter);
        let ids = prompt_ids(
            &trusted,
            &untrusted,
            &added,
            &PromptTemplate::ChatMl.segments(&p),
        )
        .unwrap();
        let empty = crate::Prompt {
            user: String::new(),
            assistant_prefix: String::new(),
        };
        let template_only = prompt_ids(
            &trusted,
            &untrusted,
            &added,
            &PromptTemplate::ChatMl.segments(&empty),
        )
        .unwrap();
        let count = |v: &[u32]| v.iter().filter(|i| added.contains(i)).count();
        assert_eq!(
            count(&ids),
            count(&template_only),
            "only the template's own"
        );
    }

    #[test]
    fn missing_files_are_unavailable_not_downloaded() {
        let r = CandleBackend::load(
            Path::new("/nonexistent/model.gguf"),
            Path::new("/nonexistent/tokenizer.json"),
            CandleOptions {
                device: CandleDevice::Cpu,
                ..Default::default()
            },
        );
        assert!(matches!(r, Err(DecideError::Unavailable(_))));
    }

    #[test]
    fn log_sum_exp_is_stable() {
        assert!((log_sum_exp(&[0.0, 0.0]) - 2f32.ln()).abs() < 1e-6);
        assert!((log_sum_exp(&[1000.0]) - 1000.0).abs() < 1e-3);
        assert_eq!(log_sum_exp(&[]), f32::NEG_INFINITY);
    }
}
