//! Verifying a pinned model file and loading tier 2 from a setting.
//!
//! The app's whole switch is [`Tier2Config`]: with `enabled` false (the
//! default) nothing is read. With it on, [`load_tier2`] finds the pinned
//! file under the models directory, checks its size and SHA-256 against the
//! manifest, loads it on llama.cpp (the `llama` feature) and returns a
//! [`DecisionModel`] wrapped in [`GuardedDecider`]. Nothing here downloads:
//! a missing file is an error that names the `reflex-decide fetch` command.

use crate::guard::{GuardedDecider, DEFAULT_MIN_CONFIDENCE};
use crate::manifest::{self, ModelSpec};
use crate::sha256::sha256_file;
use reflex_types::{DecideError, DecisionModel};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use thiserror::Error;

/// The tier 2 setting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Tier2Config {
    /// Tier 2 runs only when this is true. Default false.
    pub enabled: bool,
    /// Manifest id of the model ([`crate::MANIFEST`]).
    pub model: String,
    /// Models directory. `~/` is expanded. Default: `$REFLEX_MODEL_DIR`, else
    /// `~/Library/Caches/Reflex/models/decide`.
    pub models_dir: Option<PathBuf>,
    /// Probability below which a decision abstains and the request goes to
    /// tier 3. A floor: a routine's own `accept` threshold still applies.
    pub min_confidence: f32,
    /// Reuse the KV cache of the common prompt prefix.
    pub prefix_cache: bool,
    /// Run on the CPU instead of Metal.
    pub cpu: bool,
    /// Softmax temperature, for calibration fitted on labeled decisions.
    pub temperature: f32,
    /// Hash the whole file at every load. Off by default: after a full
    /// check a stamp beside the file records its size, modification time and
    /// checksum, and a later load with the same size and time skips the
    /// hashing (several seconds for a 1.4 GB file).
    pub full_verify_every_load: bool,
}

impl Default for Tier2Config {
    fn default() -> Self {
        Tier2Config {
            enabled: false,
            model: manifest::DEFAULT_MODEL_ID.to_owned(),
            models_dir: None,
            min_confidence: DEFAULT_MIN_CONFIDENCE,
            prefix_cache: true,
            cpu: false,
            temperature: 1.0,
            full_verify_every_load: false,
        }
    }
}

/// Why tier 2 could not be loaded. Every variant leaves the app without
/// tier 2, never with an unchecked model.
#[derive(Debug, Error)]
pub enum ModelError {
    /// The setting names a model that is not in the manifest.
    #[error("unknown tier 2 model {0:?}; run `reflex-decide models` for the list")]
    UnknownModel(String),
    /// No models directory: neither the setting, `$REFLEX_MODEL_DIR` nor `$HOME`.
    #[error("no models directory: set tier2.models_dir or REFLEX_MODEL_DIR")]
    NoModelDir,
    /// The file is not on disk.
    #[error("model {id} is not downloaded; with the human's approval run `reflex-decide fetch {id} --yes-download`")]
    NotDownloaded {
        /// Manifest id.
        id: String,
    },
    /// The file has the wrong size.
    #[error("model file {file} has {got} bytes, the pinned file has {want}")]
    WrongSize {
        /// File name.
        file: String,
        /// Size on disk.
        got: u64,
        /// Pinned size.
        want: u64,
    },
    /// The file's SHA-256 differs from the pinned one.
    #[error("model file {file} has SHA-256 {got}, the pinned file has {want}")]
    ChecksumMismatch {
        /// File name.
        file: String,
        /// Checksum on disk.
        got: String,
        /// Pinned checksum.
        want: String,
    },
    /// Reading the file failed.
    #[error("reading model file {file}: {message}")]
    Io {
        /// File name.
        file: String,
        /// The error.
        message: String,
    },
    /// The build has no runtime for the model.
    #[error("this build has no {0} runtime; build with `--features {0}`")]
    FeatureMissing(&'static str),
    /// The runtime failed to load the file.
    #[error("loading the model: {0}")]
    Load(DecideError),
}

/// What [`verify_model`] checked.
#[derive(Debug, Clone, PartialEq)]
pub struct Verified {
    /// File size in bytes.
    pub bytes: u64,
    /// SHA-256, equal to the pinned one.
    pub sha256: String,
    /// Time spent hashing, in milliseconds. Zero when the stamp was used.
    pub ms: f64,
    /// True when a stamp from an earlier full check was used instead of
    /// hashing.
    pub from_stamp: bool,
}

/// Checks `path` against `spec`: size first (cheap), then SHA-256.
pub fn verify_model(path: &Path, spec: &ModelSpec) -> Result<Verified, ModelError> {
    let file = spec.file.to_owned();
    let meta = std::fs::metadata(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => ModelError::NotDownloaded {
            id: spec.id.to_owned(),
        },
        _ => ModelError::Io {
            file: file.clone(),
            message: e.kind().to_string(),
        },
    })?;
    if meta.len() != spec.size_bytes {
        return Err(ModelError::WrongSize {
            file,
            got: meta.len(),
            want: spec.size_bytes,
        });
    }
    let start = Instant::now();
    let (sha, bytes) = sha256_file(path).map_err(|e| ModelError::Io {
        file: file.clone(),
        message: e.kind().to_string(),
    })?;
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    if bytes != spec.size_bytes {
        return Err(ModelError::WrongSize {
            file,
            got: bytes,
            want: spec.size_bytes,
        });
    }
    if sha != spec.sha256 {
        return Err(ModelError::ChecksumMismatch {
            file,
            got: sha,
            want: spec.sha256.to_owned(),
        });
    }
    Ok(Verified {
        bytes,
        sha256: sha,
        ms,
        from_stamp: false,
    })
}

/// The stamp file beside a model file.
pub fn stamp_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".verified");
    path.with_file_name(name)
}

/// `<size> <mtime ns> <sha256>` of the file as it is now, with the pinned
/// checksum. `None` when the time cannot be read.
fn stamp_line(path: &Path, spec: &ModelSpec) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some(format!("{} {mtime} {}", meta.len(), spec.sha256))
}

/// [`verify_model`], skipped when a stamp from an earlier full check still
/// matches the file's size and modification time; a full check writes the
/// stamp. Anyone able to rewrite the stamp could also rewrite this program
/// in the same account, so the stamp guards against corruption and swapped
/// files, not against that.
pub fn verify_model_stamped(path: &Path, spec: &ModelSpec) -> Result<Verified, ModelError> {
    let now = stamp_line(path, spec);
    if let (Some(now), Ok(saved)) = (&now, std::fs::read_to_string(stamp_path(path))) {
        if saved.trim() == now {
            return Ok(Verified {
                bytes: spec.size_bytes,
                sha256: spec.sha256.to_owned(),
                ms: 0.0,
                from_stamp: true,
            });
        }
    }
    let _ = std::fs::remove_file(stamp_path(path));
    let verified = verify_model(path, spec)?;
    if let Some(line) = stamp_line(path, spec) {
        let _ = std::fs::write(stamp_path(path), format!("{line}\n"));
    }
    Ok(verified)
}

/// A loaded, verified tier 2.
pub struct Tier2 {
    /// The decision model, guarded. Pass it to the matcher's `with_decider`.
    pub model: Arc<dyn DecisionModel>,
    /// The pinned file it came from.
    pub spec: &'static ModelSpec,
    /// What the checksum check found.
    pub verified: Verified,
    /// Time to load the verified file into the runtime, in milliseconds.
    pub load_ms: f64,
    /// The confidence floor from the setting.
    pub min_confidence: f32,
}

impl std::fmt::Debug for Tier2 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tier2")
            .field("model", &self.model.name())
            .field("spec", &self.spec.id)
            .field("load_ms", &self.load_ms)
            .finish_non_exhaustive()
    }
}

/// The models directory for a setting.
pub fn resolve_model_dir(config: &Tier2Config) -> Result<PathBuf, ModelError> {
    match &config.models_dir {
        Some(d) => Ok(manifest::expand_home(d)),
        None => manifest::model_dir().ok_or(ModelError::NoModelDir),
    }
}

/// Loads tier 2 as the setting says. `Ok(None)` when it is switched off.
///
/// Order: manifest lookup, file present, runtime compiled in, size and
/// SHA-256, runtime load, guard. Any failure returns an error and no model.
pub fn load_tier2(config: &Tier2Config) -> Result<Option<Tier2>, ModelError> {
    if !config.enabled {
        return Ok(None);
    }
    let spec = manifest::find(&config.model)
        .ok_or_else(|| ModelError::UnknownModel(config.model.clone()))?;
    let path = spec.path_in(&resolve_model_dir(config)?);
    if !path.exists() {
        return Err(ModelError::NotDownloaded {
            id: spec.id.to_owned(),
        });
    }
    // Before hashing gigabytes for a build that cannot run them.
    if !cfg!(feature = "llama") {
        return Err(ModelError::FeatureMissing("llama"));
    }
    load_verified(spec, &path, config, runtime_load).map(Some)
}

type Loader = fn(&ModelSpec, &Path, &Tier2Config) -> Result<Box<dyn DecisionModel>, ModelError>;

/// Verify, then load with `load`, then guard. Split out so the order is
/// tested without a runtime.
fn load_verified(
    spec: &'static ModelSpec,
    path: &Path,
    config: &Tier2Config,
    load: Loader,
) -> Result<Tier2, ModelError> {
    let verified = if config.full_verify_every_load {
        verify_model(path, spec)?
    } else {
        verify_model_stamped(path, spec)?
    };
    let start = Instant::now();
    let inner = load(spec, path, config)?;
    let load_ms = start.elapsed().as_secs_f64() * 1000.0;
    Ok(Tier2 {
        model: Arc::new(GuardedDecider::from_box(inner)),
        spec,
        verified,
        load_ms,
        min_confidence: config.min_confidence,
    })
}

#[cfg(feature = "llama")]
fn runtime_load(
    spec: &ModelSpec,
    path: &Path,
    config: &Tier2Config,
) -> Result<Box<dyn DecisionModel>, ModelError> {
    use crate::{LlamaCppBackend, LlamaOptions, LogitDecider};
    let manifest::Runtime::LlamaCpp = spec.runtime;
    let options = LlamaOptions {
        gpu_layers: if config.cpu { 0 } else { u32::MAX },
        template: spec.template,
        prefix_cache: config.prefix_cache,
        ..Default::default()
    };
    let backend = LlamaCppBackend::load(path, options).map_err(ModelError::Load)?;
    Ok(Box::new(
        LogitDecider::new(backend)
            .with_style(spec.style)
            .with_temperature(config.temperature),
    ))
}

#[cfg(not(feature = "llama"))]
fn runtime_load(
    _spec: &ModelSpec,
    _path: &Path,
    _config: &Tier2Config,
) -> Result<Box<dyn DecisionModel>, ModelError> {
    Err(ModelError::FeatureMissing("llama"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{Runtime, Standing};
    use crate::sha256::sha256_hex;
    use crate::{FakeDecider, PromptStyle, PromptTemplate};

    fn temp_dir(tag: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("reflex-decide-load-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn spec_for(content: &[u8]) -> &'static ModelSpec {
        Box::leak(Box::new(ModelSpec {
            id: "test-model",
            name: "test",
            repo: "test/repo",
            revision: "0000000000000000000000000000000000000000",
            file: "test.gguf",
            subdir: "test",
            sha256: Box::leak(sha256_hex(content).unwrap().into_boxed_str()),
            size_bytes: content.len() as u64,
            license: "none",
            base: "none",
            runtime: Runtime::LlamaCpp,
            template: PromptTemplate::ChatMl,
            style: PromptStyle::Letter,
            standing: Standing::Candidate,
            measured: "not measured",
        }))
    }

    fn fake_loader(
        _: &ModelSpec,
        _: &Path,
        _: &Tier2Config,
    ) -> Result<Box<dyn DecisionModel>, ModelError> {
        Ok(Box::new(FakeDecider::new()))
    }

    fn must_not_load(
        _: &ModelSpec,
        _: &Path,
        _: &Tier2Config,
    ) -> Result<Box<dyn DecisionModel>, ModelError> {
        panic!("an unverified file reached the runtime")
    }

    #[test]
    fn disabled_reads_nothing() {
        let cfg = Tier2Config {
            models_dir: Some("does/not/exist".into()),
            ..Default::default()
        };
        assert!(!cfg.enabled);
        assert!(load_tier2(&cfg).unwrap().is_none());
    }

    #[test]
    fn unknown_or_missing_model_is_an_error_naming_fetch() {
        let dir = temp_dir("missing");
        let mut cfg = Tier2Config {
            enabled: true,
            models_dir: Some(dir.clone()),
            ..Default::default()
        };
        let err = load_tier2(&cfg).unwrap_err();
        assert!(matches!(err, ModelError::NotDownloaded { .. }), "{err}");
        assert!(err.to_string().contains("--yes-download"));
        cfg.model = "nope".into();
        assert!(matches!(
            load_tier2(&cfg).unwrap_err(),
            ModelError::UnknownModel(_)
        ));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_a_file_matching_size_and_checksum_reaches_the_runtime() {
        let dir = temp_dir("verify");
        let good = b"pretend weights".as_slice();
        let spec = spec_for(good);
        let path = dir.join("w.gguf");
        let cfg = Tier2Config::default();

        // Same size, other bytes: checksum mismatch.
        std::fs::write(&path, b"pretend weighTS").unwrap();
        let err = load_verified(spec, &path, &cfg, must_not_load).unwrap_err();
        assert!(matches!(err, ModelError::ChecksumMismatch { .. }), "{err}");

        // Other size.
        std::fs::write(&path, b"short").unwrap();
        let err = load_verified(spec, &path, &cfg, must_not_load).unwrap_err();
        assert!(matches!(err, ModelError::WrongSize { got: 5, .. }), "{err}");

        // The pinned bytes load, guarded, and leave a stamp.
        std::fs::write(&path, good).unwrap();
        let t2 = load_verified(spec, &path, &cfg, fake_loader).unwrap();
        assert_eq!(t2.verified.sha256, spec.sha256);
        assert_eq!(t2.verified.bytes, good.len() as u64);
        assert!(!t2.verified.from_stamp);
        assert_eq!(t2.model.name(), "fake-decider");
        assert_eq!(t2.min_confidence, DEFAULT_MIN_CONFIDENCE);
        assert!(stamp_path(&path).exists());

        // The next load uses the stamp; the setting can force a full check.
        let again = load_verified(spec, &path, &cfg, fake_loader).unwrap();
        assert!(again.verified.from_stamp);
        let full = Tier2Config {
            full_verify_every_load: true,
            ..Tier2Config::default()
        };
        assert!(
            !load_verified(spec, &path, &full, fake_loader)
                .unwrap()
                .verified
                .from_stamp
        );

        // A swapped file of the same size no longer matches the stamp's
        // time, is hashed again and refused, and its stamp is gone.
        let was = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::fs::write(&path, b"pretend weighTS").unwrap();
        // A later time, whatever the clock and the file system's grain.
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(was + std::time::Duration::from_secs(1))
            .unwrap();
        let err = load_verified(spec, &path, &cfg, must_not_load).unwrap_err();
        assert!(matches!(err, ModelError::ChecksumMismatch { .. }), "{err}");
        assert!(!stamp_path(&path).exists());

        // A forged stamp with another checksum is not trusted.
        std::fs::write(&path, good).unwrap();
        let line = stamp_line(&path, spec)
            .unwrap()
            .replace(spec.sha256, &"0".repeat(64));
        std::fs::write(stamp_path(&path), line).unwrap();
        assert!(
            !load_verified(spec, &path, &cfg, fake_loader)
                .unwrap()
                .verified
                .from_stamp
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(not(feature = "llama"))]
    #[test]
    fn without_the_llama_feature_a_verified_file_still_does_not_load() {
        let dir = temp_dir("feature");
        let good = b"pretend weights".as_slice();
        let spec = spec_for(good);
        let path = dir.join("w.gguf");
        std::fs::write(&path, good).unwrap();
        let err = load_verified(spec, &path, &Tier2Config::default(), runtime_load).unwrap_err();
        assert!(matches!(err, ModelError::FeatureMissing("llama")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_setting_parses_with_defaults_and_rejects_unknown_keys() {
        let cfg: Tier2Config = serde_json::from_str(r#"{"enabled":true}"#).unwrap();
        assert_eq!(cfg.model, manifest::DEFAULT_MODEL_ID);
        assert!(cfg.prefix_cache);
        assert!(serde_json::from_str::<Tier2Config>(r#"{"enabeld":true}"#).is_err());
    }
}
