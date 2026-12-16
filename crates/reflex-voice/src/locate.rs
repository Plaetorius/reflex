//! Finding the speech helper and the model files at run time.

use reflex_types::VoiceError;
use std::path::{Path, PathBuf};

/// File name of the speech helper executable.
pub const HELPER_NAME: &str = "reflex-voice-coreml";

/// Environment variable that names the helper explicitly (development and
/// tests). Checked first.
pub const HELPER_ENV: &str = "REFLEX_VOICE_COREML_HELPER";

/// Environment variable that overrides the models directory.
pub const MODELS_ENV: &str = "REFLEX_MODELS_DIR";

/// Where `scripts/build-helper.sh` puts the helper in a development checkout.
/// This path is set at compile time and only exists on the build machine.
pub const DEV_HELPER: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../target/reflex-voice/swift/release/reflex-voice-coreml"
);

/// The command that builds the helper, for error messages.
pub const BUILD_HELPER_COMMAND: &str = "crates/reflex-voice/scripts/build-helper.sh";

/// The command that installs the models, for error messages.
pub const DOWNLOAD_COMMAND: &str = "crates/reflex-voice/scripts/download-models.sh eou tdt";

/// Finds the speech helper: `$REFLEX_VOICE_COREML_HELPER` if set, then next to
/// the running executable (where the app bundle ships it, `Contents/MacOS/`),
/// then `Contents/Helpers/` of the bundle, then the development build path.
pub fn locate_helper() -> Result<PathBuf, VoiceError> {
    let mut tried = Vec::new();
    if let Some(p) = std::env::var_os(HELPER_ENV) {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Ok(p);
        }
        tried.push(p);
    }
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf))
    {
        let beside = dir.join(HELPER_NAME);
        if beside.is_file() {
            return Ok(beside);
        }
        tried.push(beside);
        let helpers = dir.join("../Helpers").join(HELPER_NAME);
        if helpers.is_file() {
            return Ok(helpers);
        }
        tried.push(helpers);
    }
    let dev = PathBuf::from(DEV_HELPER);
    if dev.is_file() {
        return Ok(dev);
    }
    tried.push(dev);
    Err(VoiceError::Unavailable(format!(
        "the speech helper {HELPER_NAME} was not found (looked at: {}). Build it with {BUILD_HELPER_COMMAND}",
        tried
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    )))
}

/// The models directory: `$REFLEX_MODELS_DIR`, else
/// `~/Library/Caches/Reflex/models`.
pub fn models_dir() -> Result<PathBuf, VoiceError> {
    if let Some(p) = std::env::var_os(MODELS_ENV) {
        return Ok(PathBuf::from(p));
    }
    std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join("Library/Caches/Reflex/models"))
        .ok_or_else(|| VoiceError::Unavailable("HOME is not set, cannot find the models".into()))
}

/// The model directories the speech setup needs, checked to exist. Nothing is
/// ever downloaded here: a missing model is an error that names the command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ModelDirs {
    pub(crate) streaming: PathBuf,
    pub(crate) offline: PathBuf,
}

impl ModelDirs {
    pub(crate) fn find(root: &Path) -> Result<Self, VoiceError> {
        let streaming = root.join("parakeet-eou-120m-coreml/160ms");
        let offline = root.join("parakeet-tdt-0.6b-v2-coreml");
        let needed = [
            streaming.join("streaming_encoder.mlmodelc"),
            streaming.join("decoder.mlmodelc"),
            streaming.join("joint_decision.mlmodelc"),
            streaming.join("vocab.json"),
            offline.join("Preprocessor.mlmodelc"),
            offline.join("Encoder.mlmodelc"),
            offline.join("Decoder.mlmodelc"),
            offline.join("JointDecision.mlmodelc"),
        ];
        let missing: Vec<String> = needed
            .iter()
            .filter(|p| !p.exists())
            .map(|p| p.display().to_string())
            .collect();
        if !missing.is_empty() {
            return Err(VoiceError::Unavailable(format!(
                "speech model files are missing: {}. Install them with {DOWNLOAD_COMMAND}",
                missing.join(", ")
            )));
        }
        Ok(Self { streaming, offline })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_models_name_the_download_command() {
        let root = std::env::temp_dir().join("reflex-voice-no-models-here");
        let Err(VoiceError::Unavailable(msg)) = ModelDirs::find(&root) else {
            panic!("expected Unavailable");
        };
        assert!(msg.contains(DOWNLOAD_COMMAND), "{msg}");
        assert!(msg.contains("streaming_encoder.mlmodelc"), "{msg}");
    }
}
