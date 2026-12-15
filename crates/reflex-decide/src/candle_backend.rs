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

use crate::logit::LogitBackend;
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

/// How the prompt is wrapped before tokenization.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PromptTemplate {
    /// The prompt as is, for base models.
    Raw,
    /// A ChatML user turn followed by an open assistant turn with an empty
    /// think block, as Qwen3 chat models expect when not thinking.
    #[default]
    ChatMl,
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
    tokenizer: Tokenizer,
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
        let file_name = model_path
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default();
        let device_name = if device.is_metal() { "metal" } else { "cpu" };
        Ok(CandleBackend {
            inner: Mutex::new(Inner {
                model,
                tokenizer,
                device,
            }),
            options,
            name: format!("candle:{file_name}:{device_name}"),
        })
    }

    fn wrap(&self, prompt: &str) -> String {
        match self.options.template {
            PromptTemplate::Raw => prompt.to_owned(),
            PromptTemplate::ChatMl => format!(
                "<|im_start|>user\n{prompt}<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n"
            ),
        }
    }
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
        prompt: &str,
        labels: &[&str],
        cancel: &CancelToken,
    ) -> Result<Vec<f32>, DecideError> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| DecideError::Runtime("model lock poisoned".into()))?;
        let inner = &mut *inner;
        let enc = inner
            .tokenizer
            .encode(self.wrap(prompt).as_str(), false)
            .map_err(runtime("tokenize"))?;
        let ids = enc.get_ids();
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
