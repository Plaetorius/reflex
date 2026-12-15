use crate::error::{Error, Result};
use crate::record::{Record, Source};
use crate::time;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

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

#[derive(Debug, Clone)]
enum Entry {
    Record(Record),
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
            Entry::Record(r) => Some(r),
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

    /// The record with this id, for editing.
    pub fn get_mut(&mut self, id: &str) -> Option<&mut Record> {
        self.entries.iter_mut().find_map(|e| match e {
            Entry::Record(r) if r.id == id => Some(r),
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

    /// `~/Library/Application Support/Reflex/requests.jsonl`.
    pub fn default_path() -> Result<PathBuf> {
        let home = std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .ok_or(Error::NoHome)?;
        Ok(PathBuf::from(home).join("Library/Application Support/Reflex/requests.jsonl"))
    }

    /// The path of the backing file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn ensure_parent(&self) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(Error::io("create directory", parent))?;
            }
        }
        Ok(())
    }

    /// Opens the file for appending, creating it (mode 0600) if needed, and
    /// makes sure the next write starts on a fresh line.
    fn open_append(&self) -> Result<File> {
        self.ensure_parent()?;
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

    fn write_record(&self, file: &mut File, record: &Record) -> Result<()> {
        let mut line = serde_json::to_vec(record).map_err(|_| Error::Encode)?;
        line.push(b'\n');
        // One write_all of a whole line on an O_APPEND file: concurrent
        // appenders never interleave inside a line on a local file system.
        file.write_all(&line)
            .map_err(Error::io("append to", &self.path))
    }

    /// Appends one record as one line.
    pub fn append(&self, record: &Record) -> Result<()> {
        let mut file = self.open_append()?;
        self.write_record(&mut file, record)
    }

    /// Records one request now. The text is trimmed and must not be empty.
    pub fn add(&self, source: Source, text: &str) -> Result<Record> {
        let text = text.trim();
        if text.is_empty() {
            return Err(Error::EmptyText);
        }
        let record = Record::new(source, text);
        self.append(&record)?;
        Ok(record)
    }

    /// Reads requests from `reader`, one per line, until EOF. Each non-blank
    /// line is trimmed and appended as soon as it is read. Returns how many
    /// requests were recorded.
    pub fn capture<R: BufRead>(&self, mut reader: R, source: Source) -> Result<usize> {
        let mut file = None;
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
            let text = line.trim();
            if text.is_empty() {
                continue;
            }
            if file.is_none() {
                file = Some(self.open_append()?);
            }
            if let Some(f) = file.as_mut() {
                self.write_record(f, &Record::new(source, text))?;
            }
            count += 1;
        }
        Ok(count)
    }

    /// Reads the whole file. A missing file is an empty log. Lines that are
    /// not valid records are returned as [`CorruptLine`]s, not as an error.
    pub fn load(&self) -> Result<Log> {
        match fs::read(&self.path) {
            Ok(raw) => Ok(parse(raw)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Log::default()),
            Err(e) => Err(Error::io("read", &self.path)(e)),
        }
    }

    /// Rewrites the file from `log` through a temp file and a rename.
    ///
    /// Lines appended by another process since `log` was loaded are kept.
    /// Corrupt lines are written back verbatim. If the file was otherwise
    /// changed since loading, nothing is written and [`Error::FileChanged`]
    /// is returned. On success `log` is reloaded from what was written.
    pub fn save(&self, log: &mut Log) -> Result<()> {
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

        self.ensure_parent()?;
        let tmp = self.temp_path();
        let written = write_new(&tmp, &out).and_then(|()| {
            fs::rename(&tmp, &self.path).map_err(Error::io("rename onto", &self.path))
        });
        if written.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        written?;
        *log = parse(out);
        Ok(())
    }

    fn temp_path(&self) -> PathBuf {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let name = self
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "requests.jsonl".into());
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        self.path
            .with_file_name(format!(".{name}.tmp-{}-{n}", std::process::id()))
    }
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
                Ok(r) => Entry::Record(r),
            },
        };
        entries.push(entry);
    }
    Log { entries, raw }
}

/// Describes a JSON error by category and column only. serde's own message
/// can quote values from the line, which may be private request text.
fn describe(e: &serde_json::Error) -> String {
    use serde_json::error::Category;
    let what = match e.classify() {
        Category::Syntax => "invalid JSON",
        Category::Eof => "truncated JSON",
        Category::Data => "not a valid record (missing or wrong field)",
        Category::Io => "unreadable",
    };
    format!("{what} at column {}", e.column())
}
