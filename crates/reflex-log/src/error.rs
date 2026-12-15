use std::io;
use std::path::PathBuf;

/// Errors from `reflex-log`.
///
/// No variant carries request text, so these messages are safe to print or log.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// An I/O operation on a file or stream failed.
    #[error("could not {op} {}: {source}", path.display())]
    Io {
        /// What was being done, for example `read` or `rename`.
        op: &'static str,
        /// The file or stream involved (`<stdin>` and `<stdout>` for streams).
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: io::Error,
    },
    /// The command line was not understood.
    #[error("{0}")]
    Usage(String),
    /// `HOME` is not set, so the default log path cannot be built.
    #[error("HOME is not set; pass --file <path>")]
    NoHome,
    /// A request with no text was given.
    #[error("the request text is empty")]
    EmptyText,
    /// A record could not be encoded as JSON.
    #[error("could not encode a record as JSON")]
    Encode,
    /// The log file was replaced by another process during a rewrite.
    #[error("the log file was changed by another process during labeling; nothing was written, run the command again")]
    FileChanged,
}

impl Error {
    pub(crate) fn io(
        op: &'static str,
        path: impl Into<PathBuf>,
    ) -> impl FnOnce(io::Error) -> Error {
        let path = path.into();
        move |source| Error::Io { op, path, source }
    }
}

/// Result alias for this crate.
pub type Result<T> = std::result::Result<T, Error>;
