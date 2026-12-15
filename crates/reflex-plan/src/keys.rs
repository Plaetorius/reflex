//! API keys for tier 3 providers: from the environment or the macOS
//! Keychain, held in memory only.
//!
//! A key is never written to disk, never logged, never put in an error
//! message and never shown by `Debug`. [`ApiKey`] prints as `***`.

use reflex_types::LlmError;
use std::collections::BTreeMap;

/// An API key. `Debug` prints `***`; there is no `Display`. The bytes are
/// overwritten when it is dropped (best effort: copies the allocator or the
/// HTTP layer made are out of reach).
pub struct ApiKey(String);

impl ApiKey {
    /// Wraps a key.
    pub fn new(key: String) -> Self {
        ApiKey(key)
    }

    /// The key, for the one place that puts it in a request header.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("***")
    }
}

impl Drop for ApiKey {
    fn drop(&mut self) {
        let mut bytes = std::mem::take(&mut self.0).into_bytes();
        bytes.iter_mut().for_each(|b| *b = 0);
        std::hint::black_box(&bytes);
    }
}

/// Where keys come from.
pub trait KeySource: Send + Sync {
    /// The key for this provider. [`LlmError::NoKey`] naming the provider,
    /// never the key, when there is none.
    fn key(&self, provider: &str) -> Result<ApiKey, LlmError>;
}

type Lookup = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Keys from environment variables, one variable name per provider.
pub struct EnvKeySource {
    vars: BTreeMap<String, String>,
    lookup: Lookup,
}

impl std::fmt::Debug for EnvKeySource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnvKeySource")
            .field("vars", &self.vars)
            .finish()
    }
}

impl Default for EnvKeySource {
    fn default() -> Self {
        EnvKeySource::new()
    }
}

impl EnvKeySource {
    /// A source that reads the process environment, with no provider
    /// mapped yet.
    pub fn new() -> Self {
        EnvKeySource {
            vars: BTreeMap::new(),
            lookup: Box::new(|name| std::env::var(name).ok()),
        }
    }

    /// A source that reads variables through `lookup` instead of the
    /// process environment. For tests.
    pub fn with_lookup(lookup: impl Fn(&str) -> Option<String> + Send + Sync + 'static) -> Self {
        EnvKeySource {
            vars: BTreeMap::new(),
            lookup: Box::new(lookup),
        }
    }

    /// Reads `provider`'s key from the variable `var`.
    pub fn var(mut self, provider: &str, var: &str) -> Self {
        self.vars.insert(provider.to_owned(), var.to_owned());
        self
    }

    /// The variable name used for a provider.
    pub fn var_for(&self, provider: &str) -> Option<&str> {
        self.vars.get(provider).map(String::as_str)
    }
}

impl KeySource for EnvKeySource {
    fn key(&self, provider: &str) -> Result<ApiKey, LlmError> {
        let no_key = || LlmError::NoKey(provider.to_owned());
        let var = self.vars.get(provider).ok_or_else(no_key)?;
        match (self.lookup)(var) {
            Some(v) if !v.trim().is_empty() => Ok(ApiKey(v.trim().to_owned())),
            _ => Err(no_key()),
        }
    }
}

/// Tries each source in order; the first key found wins.
pub struct ChainKeySource(pub Vec<Box<dyn KeySource>>);

impl KeySource for ChainKeySource {
    fn key(&self, provider: &str) -> Result<ApiKey, LlmError> {
        for source in &self.0 {
            if let Ok(k) = source.key(provider) {
                return Ok(k);
            }
        }
        Err(LlmError::NoKey(provider.to_owned()))
    }
}

/// Keychain service name under which tier 3 keys are stored.
pub const KEYCHAIN_SERVICE: &str = "dev.reflex.tier3";

/// True when a provider name is safe to use as a Keychain account and as a
/// command-line argument: ASCII letters, digits, `.`, `_`, `-` and `/`, not
/// starting with `-`, at most 64 bytes.
pub fn valid_provider_name(provider: &str) -> bool {
    !provider.is_empty()
        && provider.len() <= 64
        && !provider.starts_with('-')
        && provider
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
}

/// Keys from the macOS Keychain: a generic password with service
/// [`KEYCHAIN_SERVICE`] and the provider name as account.
///
/// Read with `/usr/bin/security find-generic-password -s <service> -a
/// <provider> -w`, run with an argument vector (no shell), the key read
/// from the child's stdout pipe. The key never appears in an argument, a
/// file or an error. Chosen over the Security framework to keep this crate
/// free of `unsafe` and of FFI dependencies. Store a key with
/// `security add-generic-password -s dev.reflex.tier3 -a <provider> -w`,
/// which prompts for it.
#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Default)]
pub struct KeychainKeySource;

#[cfg(target_os = "macos")]
impl KeySource for KeychainKeySource {
    fn key(&self, provider: &str) -> Result<ApiKey, LlmError> {
        let no_key = || LlmError::NoKey(provider.to_owned());
        if !valid_provider_name(provider) {
            return Err(no_key());
        }
        let out = std::process::Command::new("/usr/bin/security")
            .args([
                "find-generic-password",
                "-s",
                KEYCHAIN_SERVICE,
                "-a",
                provider,
                "-w",
            ])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .map_err(|_| no_key())?;
        if !out.status.success() {
            return Err(no_key());
        }
        let key = String::from_utf8(out.stdout).map_err(|_| no_key())?;
        let key = key.trim_end_matches(['\n', '\r']).to_owned();
        if key.is_empty() {
            return Err(no_key());
        }
        Ok(ApiKey(key))
    }
}
