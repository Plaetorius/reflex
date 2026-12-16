//! The pinned tier 2 model files: what `reflex-decide fetch` would download
//! and what the loader accepts.
//!
//! Every entry names a Hugging Face repository, a commit revision, one file
//! and its SHA-256. The loader refuses a file whose size or checksum differs.
//! The revisions and checksums are the ones `scripts/download-models.sh`
//! pinned during the model survey (see `MODELS.md`).
//!
//! **Not verified in this pass, no network:** the sizes are those of copies
//! downloaded on 2026-12-15 through the checksum-checking script, and the
//! licenses are the Hugging Face tags read during the survey on 2026-12-15.
//! Both are labeled "target" wherever they are printed, until checked again.

use crate::logit::PromptTemplate;
use crate::question::PromptStyle;
use std::path::PathBuf;

/// The runtime a model file is meant for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Runtime {
    /// llama.cpp through the `llama` feature.
    LlamaCpp,
}

/// Where a model stands in the choice of the tier 2 model (H6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// The provisional default: the best measured so far, not an H6 result.
    Provisional,
    /// A candidate, benchmarked or not.
    Candidate,
}

/// One pinned model file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelSpec {
    /// Short id used by the setting and the command line.
    pub id: &'static str,
    /// Human name with quantization.
    pub name: &'static str,
    /// Hugging Face repository.
    pub repo: &'static str,
    /// Repository commit the file is pinned to.
    pub revision: &'static str,
    /// File name in the repository.
    pub file: &'static str,
    /// Folder of the file under the models directory. The same folders as
    /// `scripts/download-models.sh`, so copies it made are found.
    pub subdir: &'static str,
    /// SHA-256 of the file, lower-case hexadecimal.
    pub sha256: &'static str,
    /// Size of the file in bytes. **Target**: from a copy downloaded on
    /// 2026-12-15, not re-checked offline.
    pub size_bytes: u64,
    /// License of the weights. **Target**: the Hugging Face tag read during
    /// the survey, not re-checked offline.
    pub license: &'static str,
    /// The model the weights come from.
    pub base: &'static str,
    /// Runtime it runs on.
    pub runtime: Runtime,
    /// Prompt template.
    pub template: PromptTemplate,
    /// Prompt style.
    pub style: PromptStyle,
    /// Standing in the model choice.
    pub standing: Standing,
    /// What is known about it on our questions, in one line.
    pub measured: &'static str,
}

impl ModelSpec {
    /// The download URL of the pinned file.
    pub fn url(&self) -> String {
        format!(
            "https://huggingface.co/{}/resolve/{}/{}",
            self.repo, self.revision, self.file
        )
    }

    /// Where the file lives under a models directory:
    /// `<dir>/<subdir>/<file>`.
    pub fn path_in(&self, dir: &std::path::Path) -> PathBuf {
        dir.join(self.subdir).join(self.file)
    }

    /// Size in gigabytes (10^9 bytes), for display.
    pub fn size_gb(&self) -> f64 {
        self.size_bytes as f64 / 1e9
    }
}

/// The provisional default model id. Not an H6 result: see `MODELS.md`.
pub const DEFAULT_MODEL_ID: &str = "qwen3.5-2b-q4km";

/// Every pinned model, the provisional default first.
pub const MANIFEST: &[ModelSpec] = &[
    ModelSpec {
        id: "qwen3.5-2b-q4km",
        name: "Qwen3.5-2B Q4_K_M",
        repo: "bartowski/Qwen_Qwen3.5-2B-GGUF",
        revision: "7d26695454df6de5fbcce2e58681e62dae06ce43",
        file: "Qwen_Qwen3.5-2B-Q4_K_M.gguf",
        subdir: "qwen3.5-2b",
        sha256: "57a1085840f497d764a7fc5d346922dbde961efb54cc792ea81d694fd846a1d8",
        size_bytes: 1_396_198_496,
        license: "Apache-2.0",
        base: "Qwen/Qwen3.5-2B",
        runtime: Runtime::LlamaCpp,
        template: PromptTemplate::ChatMl,
        style: PromptStyle::Letter,
        standing: Standing::Provisional,
        measured: "best measured: 87.1% on the 326-question one-author set, 4/130 wrong fires, \
                   p50 183 ms with the prefix cache (llama.cpp Metal, MODELS.md)",
    },
    ModelSpec {
        id: "sii-decision-4b-q4km",
        name: "SII-Decision-4B-Full Q4_K_M",
        repo: "mradermacher/SII-Decision-4B-Full-GGUF",
        revision: "ef17512f06fc0c753f1c32128b91406b3100f4ec",
        file: "SII-Decision-4B-Full.Q4_K_M.gguf",
        subdir: "sii-decision-4b",
        sha256: "209b38b068b2c562616d753ca185a7530e7a4207cb07811204e7e97e18c2bda0",
        size_bytes: 3_066_386_112,
        license: "Apache-2.0",
        base: "Qwen/Qwen3.5-4B (fine-tuned decision model, third-party GGUF)",
        runtime: Runtime::LlamaCpp,
        template: PromptTemplate::ChatMl,
        style: PromptStyle::AnswerSlot,
        standing: Standing::Candidate,
        measured: "not measured on the current prompts (the earlier 75-question run is \
                   superseded)",
    },
    ModelSpec {
        id: "qwen3.5-4b-q4km",
        name: "Qwen3.5-4B Q4_K_M",
        repo: "bartowski/Qwen_Qwen3.5-4B-GGUF",
        revision: "4168f45a16a1290d65a4ec0fa312ae917a4c15d6",
        file: "Qwen_Qwen3.5-4B-Q4_K_M.gguf",
        subdir: "qwen3.5-4b",
        sha256: "13c16f426047e2de38cd075bdade4a7bcbc8c774384876f677740cda65f8a983",
        size_bytes: 3_013_027_808,
        license: "Apache-2.0",
        base: "Qwen/Qwen3.5-4B",
        runtime: Runtime::LlamaCpp,
        template: PromptTemplate::ChatMl,
        style: PromptStyle::Letter,
        standing: Standing::Candidate,
        measured: "not measured",
    },
    ModelSpec {
        id: "qwen3-1.7b-q8",
        name: "Qwen3-1.7B Q8_0",
        repo: "Qwen/Qwen3-1.7B-GGUF",
        revision: "90862c4b9d2787eaed51d12237eafdfe7c5f6077",
        file: "Qwen3-1.7B-Q8_0.gguf",
        subdir: "qwen3-1.7b",
        sha256: "061b54daade076b5d3362dac252678d17da8c68f07560be70818cace6590cb1a",
        size_bytes: 1_834_426_016,
        license: "Apache-2.0",
        base: "Qwen/Qwen3-1.7B",
        runtime: Runtime::LlamaCpp,
        template: PromptTemplate::ChatMl,
        style: PromptStyle::Letter,
        standing: Standing::Candidate,
        measured: "fastest measured: 85.3%, but 21/130 wrong fires, p50 101 ms with the prefix \
                   cache (llama.cpp Metal, MODELS.md)",
    },
];

/// The pinned model with this id.
pub fn find(id: &str) -> Option<&'static ModelSpec> {
    MANIFEST.iter().find(|m| m.id == id)
}

/// Environment variable that overrides the models directory.
pub const MODEL_DIR_ENV: &str = "REFLEX_MODEL_DIR";

/// The models directory under a home directory:
/// `<home>/Library/Caches/Reflex/models/decide`, outside the repository.
pub fn default_model_dir_in(home: &std::path::Path) -> PathBuf {
    home.join("Library/Caches/Reflex/models/decide")
}

/// The models directory: `$REFLEX_MODEL_DIR` when set, else the default
/// under `$HOME`. `None` when neither is set.
pub fn model_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(MODEL_DIR_ENV).filter(|d| !d.is_empty()) {
        return Some(expand_home(&PathBuf::from(dir)));
    }
    home().map(|h| default_model_dir_in(&h))
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| h.len() > 1)
        .map(PathBuf::from)
}

/// Expands a leading `~/` to `$HOME`, so settings can name a directory
/// without an account name in them.
pub fn expand_home(path: &std::path::Path) -> PathBuf {
    match (path.strip_prefix("~"), home()) {
        (Ok(rest), Some(h)) => h.join(rest),
        _ => path.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_is_well_formed() {
        assert_eq!(MANIFEST[0].id, DEFAULT_MODEL_ID);
        assert!(find(DEFAULT_MODEL_ID).is_some());
        assert!(find("nope").is_none());
        assert_eq!(
            MANIFEST
                .iter()
                .filter(|m| m.standing == Standing::Provisional)
                .count(),
            1
        );
        let mut ids: Vec<&str> = MANIFEST.iter().map(|m| m.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), MANIFEST.len(), "ids are unique");
        for m in MANIFEST {
            assert_eq!(m.sha256.len(), 64, "{}", m.id);
            assert!(m
                .sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
            // A commit, never a branch name that can move.
            assert_eq!(m.revision.len(), 40, "{}", m.id);
            assert!(m.revision.bytes().all(|b| b.is_ascii_hexdigit()));
            assert!(m.file.ends_with(".gguf"));
            assert!(m.size_bytes > 100_000_000);
            assert!(m.url().starts_with("https://huggingface.co/"));
            assert!(m.url().contains(m.revision));
            assert!(!m.url().contains("/main/"));
        }
    }

    #[test]
    fn paths_stay_under_the_models_dir() {
        let dir = std::path::Path::new("models");
        let m = &MANIFEST[0];
        assert_eq!(m.path_in(dir), dir.join(m.subdir).join(m.file));
        assert_eq!(
            default_model_dir_in(std::path::Path::new("h")),
            std::path::Path::new("h/Library/Caches/Reflex/models/decide")
        );
        assert_eq!(
            expand_home(std::path::Path::new("rel/dir")),
            std::path::Path::new("rel/dir")
        );
    }
}
