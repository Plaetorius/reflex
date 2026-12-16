use crate::error::{Error, Result};
use crate::hash::Hasher;
use crate::record::{Record, Source};
use crate::time;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// File name of the request log.
pub const REQUESTS_FILE: &str = "requests.jsonl";

/// File name of the optional action log.
pub const ACTIONS_FILE: &str = "actions.jsonl";

/// File name of the sound log (vectors only), beside the request log.
pub const SOUNDS_FILE: &str = "sounds.jsonl";

/// File name of the transcript correction log, beside the request log.
pub const CORRECTIONS_FILE: &str = "corrections.jsonl";

/// File name of the resolution log (intents, slots, retries), beside the
/// request log.
pub const RESOLUTIONS_FILE: &str = "resolutions.jsonl";

/// The JSONL file that holds the log.
#[derive(Debug, Clone)]
pub struct Store {
    path: PathBuf,
}

/// A line of the file that is not a valid record.
///
/// It is kept verbatim when the file is rewritten, so nothing is lost. Its
/// `Debug` output and [`CorruptLine::reason`] never include the line's content.
#[derive(Clone)]
pub struct CorruptLine {
    /// 1-based line number in the file as it was read.
    pub line: usize,
    /// Why the line was rejected, without its content.
    pub reason: String,
    raw: Vec<u8>,
}

impl fmt::Debug for CorruptLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CorruptLine")
            .field("line", &self.line)
            .field("reason", &self.reason)
            .field("bytes", &self.raw.len())
            .finish()
    }
}

/// One non-blank line of the file, as returned by [`Log::entries`].
#[derive(Debug, Clone, Copy)]
pub enum EntryRef<'a> {
    /// A valid record.
    Record(&'a Record),
    /// A line that is not a valid record.
    Corrupt(&'a CorruptLine),
}

#[derive(Debug, Clone)]
enum Entry {
    Record(Box<Record>),
    Corrupt(CorruptLine),
}

/// The contents of the log file, as loaded.
#[derive(Debug, Clone, Default)]
pub struct Log {
    entries: Vec<Entry>,
    /// The exact bytes that were read, to detect concurrent changes on save.
    raw: Vec<u8>,
}

impl Log {
    /// All valid records, in file order.
    pub fn records(&self) -> impl Iterator<Item = &Record> {
        self.entries.iter().filter_map(|e| match e {
            Entry::Record(r) => Some(&**r),
            Entry::Corrupt(_) => None,
        })
    }

    /// All lines that could not be read as records, in file order.
    pub fn corrupt(&self) -> impl Iterator<Item = &CorruptLine> {
        self.entries.iter().filter_map(|e| match e {
            Entry::Corrupt(c) => Some(c),
            Entry::Record(_) => None,
        })
    }

    /// Every non-blank line in file order, valid or not.
    pub fn entries(&self) -> impl Iterator<Item = EntryRef<'_>> {
        self.entries.iter().map(|e| match e {
            Entry::Record(r) => EntryRef::Record(r),
            Entry::Corrupt(c) => EntryRef::Corrupt(c),
        })
    }

    /// Number of non-blank lines, valid or not.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when the file holds no non-blank line.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The record with this id, for editing.
    pub fn get_mut(&mut self, id: &str) -> Option<&mut Record> {
        self.entries.iter_mut().find_map(|e| match e {
            Entry::Record(r) if r.id == id => Some(&mut **r),
            _ => None,
        })
    }

    /// The ids of records that have no label yet, in file order.
    pub fn unlabeled_ids(&self) -> Vec<String> {
        self.records()
            .filter(|r| r.label.is_none())
            .map(|r| r.id.clone())
            .collect()
    }

    /// Writes every valid record as one JSON line to `out`. Returns the count.
    pub fn export<W: Write>(&self, out: &mut W) -> Result<usize> {
        let mut n = 0;
        for r in self.records() {
            let mut line = serde_json::to_vec(r).map_err(|_| Error::Encode)?;
            line.push(b'\n');
            out.write_all(&line)
                .map_err(Error::io("write", "<stdout>"))?;
            n += 1;
        }
        out.flush().map_err(Error::io("write", "<stdout>"))?;
        Ok(n)
    }
}

impl Store {
    /// A store backed by the file at `path`. Nothing is opened yet.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Store { path: path.into() }
    }

    /// `~/Library/Application Support/Reflex/logs/`, resolved from `HOME`
    /// at run time.
    pub fn default_dir() -> Result<PathBuf> {
        let home = std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .ok_or(Error::NoHome)?;
        Ok(PathBuf::from(home).join("Library/Application Support/Reflex/logs"))
    }

    /// `~/Library/Application Support/Reflex/logs/requests.jsonl`: the one log
    /// the app writes to and the CLI labels and reports on.
    pub fn default_path() -> Result<PathBuf> {
        Ok(Self::default_dir()?.join(REQUESTS_FILE))
    }

    /// Where earlier versions kept the hand-captured log:
    /// `~/Library/Application Support/Reflex/requests.jsonl`.
    pub fn legacy_path() -> Result<PathBuf> {
        Ok(Self::default_dir()?
            .parent()
            .map(|p| p.join(REQUESTS_FILE))
            .unwrap_or_default())
    }

    /// The path of the backing file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn ensure_parent(&self) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                create_private_dir(parent)?;
            }
        }
        Ok(())
    }

    /// The sidecar lock file. Writers (an append, or a rewrite from reading
    /// the file to the rename) hold it exclusively; [`Store::load`] holds it
    /// shared. So no append lands on a file being replaced, and no reader
    /// sees half a line. Appends hold it for one `write`. The log itself
    /// cannot carry the lock because a rewrite replaces it.
    fn lock(&self, exclusive: bool) -> Result<File> {
        self.ensure_parent()?;
        let name = self
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| REQUESTS_FILE.into());
        let lock_path = self.path.with_file_name(format!(".{name}.lock"));
        let mut opts = OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts
            .open(&lock_path)
            .map_err(Error::io("open", &lock_path))?;
        make_private(&file, &lock_path)?;
        #[cfg(unix)]
        {
            use rustix::fs::{flock, FlockOperation};
            let op = if exclusive {
                FlockOperation::LockExclusive
            } else {
                FlockOperation::LockShared
            };
            flock(&file, op).map_err(|e| Error::io("lock", &lock_path)(e.into()))?;
        }
        #[cfg(not(unix))]
        let _ = exclusive;
        Ok(file)
    }

    /// Opens the file for appending, creating it (mode 0600) if needed, and
    /// makes sure the next write starts on a fresh line.
    fn open_append(&self) -> Result<File> {
        let mut opts = OpenOptions::new();
        opts.create(true).append(true).read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts
            .open(&self.path)
            .map_err(Error::io("open", &self.path))?;
        // `mode` applies only when the file is created: a file that exists
        // with looser bits (moved from an older location, or made by hand)
        // is brought back to 0600 before anything is appended to it.
        make_private(&file, &self.path)?;
        let len = file
            .metadata()
            .map_err(Error::io("inspect", &self.path))?
            .len();
        if len > 0 {
            let mut last = [0u8; 1];
            file.seek(SeekFrom::Start(len - 1))
                .and_then(|_| file.read_exact(&mut last))
                .map_err(Error::io("read", &self.path))?;
            if last[0] != b'\n' {
                file.write_all(b"\n")
                    .map_err(Error::io("append to", &self.path))?;
            }
        }
        Ok(file)
    }

    /// Appends any serializable value as one JSON line.
    ///
    /// Under the exclusive lock, the file is opened afresh (so a rewrite's
    /// rename is always seen) and the whole line goes out in one
    /// `write_all` on an `O_APPEND` file, so appenders in several threads or
    /// processes never interleave inside a line.
    pub fn append_json<T: serde::Serialize>(&self, value: &T) -> Result<()> {
        let line = serde_json::to_vec(value).map_err(|_| Error::Encode)?;
        self.append_raw_line(&line)
    }

    /// Appends one already-encoded line (no newline in it), with the same
    /// locking as [`Store::append_json`].
    pub(crate) fn append_raw_line(&self, line: &[u8]) -> Result<()> {
        let mut buf = Vec::with_capacity(line.len() + 1);
        buf.extend_from_slice(line);
        buf.push(b'\n');
        let _lock = self.lock(true)?;
        let mut file = self.open_append()?;
        file.write_all(&buf)
            .and_then(|()| file.flush())
            .map_err(Error::io("append to", &self.path))
    }

    /// Appends one record as one line.
    pub fn append(&self, record: &Record) -> Result<()> {
        self.append_json(record)
    }

    /// Records one request now. The text is trimmed and must not be empty.
    pub fn add(&self, source: Source, text: &str) -> Result<Record> {
        self.add_with(source, text, None)
    }

    /// [`Store::add`], storing the salted hash of the text when `hasher` is
    /// given.
    pub fn add_with(&self, source: Source, text: &str, hasher: Option<&Hasher>) -> Result<Record> {
        let text = text.trim();
        if text.is_empty() {
            return Err(Error::EmptyText);
        }
        let mut record = Record::new(source, text);
        if let Some(h) = hasher {
            record.text = h.hash(text);
            record.hashed = true;
        }
        self.append(&record)?;
        Ok(record)
    }

    /// Reads requests from `reader`, one per line, until EOF. Each non-blank
    /// line is trimmed and appended as soon as it is read. Returns how many
    /// requests were recorded.
    pub fn capture<R: BufRead>(&self, reader: R, source: Source) -> Result<usize> {
        self.capture_with(reader, source, None)
    }

    /// [`Store::capture`], storing salted hashes when `hasher` is given.
    pub fn capture_with<R: BufRead>(
        &self,
        mut reader: R,
        source: Source,
        hasher: Option<&Hasher>,
    ) -> Result<usize> {
        let mut buf = Vec::new();
        let mut count = 0;
        loop {
            buf.clear();
            let n = reader
                .read_until(b'\n', &mut buf)
                .map_err(Error::io("read", "<stdin>"))?;
            if n == 0 {
                break;
            }
            let line = String::from_utf8_lossy(&buf);
            if line.trim().is_empty() {
                continue;
            }
            self.add_with(source, &line, hasher)?;
            count += 1;
        }
        Ok(count)
    }

    /// Reads the whole file. A missing file is an empty log. Lines that are
    /// not valid records are returned as [`CorruptLine`]s, not as an error.
    pub fn load(&self) -> Result<Log> {
        if !self.path.exists() {
            return Ok(Log::default());
        }
        let _lock = self.lock(false)?;
        match fs::read(&self.path) {
            Ok(raw) => Ok(parse(raw)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Log::default()),
            Err(e) => Err(Error::io("read", &self.path)(e)),
        }
    }

    /// The raw bytes of the file under the shared lock; empty when it does
    /// not exist.
    pub(crate) fn read_locked(&self) -> Result<Vec<u8>> {
        if !self.path.exists() {
            return Ok(Vec::new());
        }
        let _lock = self.lock(false)?;
        match fs::read(&self.path) {
            Ok(b) => Ok(b),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(Error::io("read", &self.path)(e)),
        }
    }

    /// Deletes the file under the exclusive lock. Returns false when there
    /// was nothing to delete. The lock file stays, empty, so a writer
    /// waiting on it is not left holding a lock on a deleted file.
    pub fn remove(&self) -> Result<bool> {
        if !self.path.exists() {
            return Ok(false);
        }
        let _lock = self.lock(true)?;
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(Error::io("delete", &self.path)(e)),
        }
    }

    /// Rewrites the file as `f` of its current bytes, through a temp file
    /// and a rename, holding the exclusive lock from the read to the rename
    /// so no append is lost. Does nothing when the file does not exist or
    /// `f` returns the bytes unchanged.
    pub(crate) fn rewrite_with(&self, f: impl FnOnce(&[u8]) -> Vec<u8>) -> Result<()> {
        if !self.path.exists() {
            return Ok(());
        }
        let _lock = self.lock(true)?;
        let current = match fs::read(&self.path) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(Error::io("read", &self.path)(e)),
        };
        let out = f(&current);
        if out == current {
            return Ok(());
        }
        self.replace_with(&out)
    }

    /// Writes `bytes` to a temp file beside the log and renames it over the
    /// log. The caller holds the exclusive lock.
    fn replace_with(&self, bytes: &[u8]) -> Result<()> {
        let tmp = self.temp_path();
        let written = write_new(&tmp, bytes).and_then(|()| {
            fs::rename(&tmp, &self.path).map_err(Error::io("rename onto", &self.path))
        });
        if written.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        written
    }

    /// Rewrites the file from `log` through a temp file and a rename.
    ///
    /// Lines appended by another process since `log` was loaded are kept.
    /// Corrupt lines are written back verbatim. If the file was otherwise
    /// changed since loading, nothing is written and [`Error::FileChanged`]
    /// is returned. On success `log` is reloaded from what was written.
    pub fn save(&self, log: &mut Log) -> Result<()> {
        let _lock = self.lock(true)?;
        let current = match fs::read(&self.path) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(Error::io("read", &self.path)(e)),
        };
        if !current.starts_with(&log.raw) {
            return Err(Error::FileChanged);
        }
        let tail = &current[log.raw.len()..];

        let mut out = Vec::with_capacity(current.len() + 64);
        for entry in &log.entries {
            match entry {
                Entry::Record(r) => {
                    out.extend(serde_json::to_vec(r).map_err(|_| Error::Encode)?);
                }
                Entry::Corrupt(c) => out.extend_from_slice(&c.raw),
            }
            out.push(b'\n');
        }
        out.extend_from_slice(tail);
        if !out.is_empty() && !out.ends_with(b"\n") {
            out.push(b'\n');
        }

        self.replace_with(&out)?;
        *log = parse(out);
        Ok(())
    }

    fn temp_path(&self) -> PathBuf {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let name = self
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| REQUESTS_FILE.into());
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        self.path
            .with_file_name(format!(".{name}.tmp-{}-{n}", std::process::id()))
    }
}

/// Creates `dir` and any missing parents with mode 0700, so the folders
/// Reflex makes for its logs are not listable by other users. A directory
/// that already exists is left as it is: `--file` may point into a shared
/// folder whose mode is not ours to change.
pub(crate) fn create_private_dir(dir: &Path) -> Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(dir)
        .map_err(Error::io("create directory", dir))
}

/// Removes group and other permission bits from an open log file.
pub(crate) fn make_private(file: &File, path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = file
            .metadata()
            .map_err(Error::io("inspect", path))?
            .permissions()
            .mode();
        if mode & 0o077 != 0 {
            file.set_permissions(fs::Permissions::from_mode(mode & 0o700))
                .map_err(Error::io("restrict", path))?;
        }
    }
    #[cfg(not(unix))]
    let _ = (file, path);
    Ok(())
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path).map_err(Error::io("create", path))?;
    f.write_all(bytes).map_err(Error::io("write", path))?;
    f.sync_all().map_err(Error::io("sync", path))
}

fn parse(raw: Vec<u8>) -> Log {
    let mut entries = Vec::new();
    for (i, line) in raw.split(|b| *b == b'\n').enumerate() {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let corrupt = |reason: String| {
            Entry::Corrupt(CorruptLine {
                line: i + 1,
                reason,
                raw: line.to_vec(),
            })
        };
        let entry = match std::str::from_utf8(line) {
            Err(_) => corrupt("not valid UTF-8".into()),
            Ok(s) => match serde_json::from_str::<Record>(s) {
                Err(e) => corrupt(describe(&e)),
                Ok(r) if !time::is_utc_iso8601(&r.ts) => {
                    corrupt("timestamp is not UTC ISO 8601".into())
                }
                Ok(r) => Entry::Record(Box::new(r)),
            },
        };
        entries.push(entry);
    }
    Log { entries, raw }
}

/// Describes a JSON error by category and column only. serde's own message
/// can quote values from the line, which may be private request text.
pub(crate) fn describe(e: &serde_json::Error) -> String {
    use serde_json::error::Category;
    let what = match e.classify() {
        Category::Syntax => "invalid JSON",
        Category::Eof => "truncated JSON",
        Category::Data => "not a valid record (missing or wrong field)",
        Category::Io => "unreadable",
    };
    match e.column() {
        0 => what.to_owned(),
        c => format!("{what} at column {c}"),
    }
}
