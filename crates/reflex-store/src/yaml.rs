//! YAML loading of hand-written app maps and routines.
//!
//! A file holds one of three things:
//!
//! - an app map: a mapping with a top-level `bundle_id` key,
//! - a single routine: any other mapping,
//! - a list of routines: a sequence.
//!
//! One document per file. Parsing and validation need no database:
//! [`parse_yaml`], [`apply_trust`], [`check_doc`] and
//! [`parse_yaml_file_with_trust`].
//!
//! YAML files are untrusted input. Whatever a file says, every routine read
//! from it starts with default `stats` and `promotion`, and routines inside a
//! map have `source: app_map`. How much else is believed depends on
//! [`Trust`].

use crate::sqlite::{engine, SqliteStore};
use reflex_types::{
    AppId, AppMap, KeyChord, Predicate, Promotion, Routine, RoutineId, Source, Stats, Status,
    Store, StoreError,
};
use serde_yaml_ng::Value;
use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};

/// How far the content of a YAML file is believed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Trust {
    /// Shipped with Reflex, in this repository's `maps/` directory. The
    /// `status` written in the file is kept.
    Bundled,
    /// Anything else. Every routine is forced to `status: shadow`, so it is
    /// matched and logged but never executed until it earns promotion, and a
    /// standalone routine gets `source: community`.
    #[default]
    External,
}

/// Overrides the self-declared trust fields of every routine in `doc`.
///
/// Always: `stats` and `promotion` reset to their defaults, and routines
/// inside a map get `source = AppMap`. Under [`Trust::External`] every
/// routine also gets `status = Shadow`, and standalone routines get
/// `source = Community`. Under [`Trust::Bundled`] the status is kept and a
/// standalone routine gets `source = AppMap`, since it ships with Reflex.
/// The source a file declares for itself is never kept.
pub fn apply_trust(doc: &mut YamlDoc, trust: Trust) {
    let (routines, in_map) = match doc {
        YamlDoc::Map(map) => (&mut map.routines, true),
        YamlDoc::Routines(rs) => (rs, false),
    };
    for r in routines {
        r.stats = Stats::default();
        r.promotion = Promotion::default();
        // The source says where the file came from. It is never read from
        // the file itself.
        r.source = if in_map || trust == Trust::Bundled {
            Source::AppMap
        } else {
            Source::Community
        };
        if trust == Trust::External {
            r.status = Status::Shadow;
        }
    }
}

/// What a YAML file holds.
#[derive(Debug, Clone, PartialEq)]
pub enum YamlDoc {
    /// An app map, with its routines inside.
    Map(Box<AppMap>),
    /// One or more routines.
    Routines(Vec<Routine>),
}

/// A problem with one file, or with one routine in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileIssue {
    /// The file.
    pub file: PathBuf,
    /// The routine concerned, when the problem is inside one.
    pub routine: Option<RoutineId>,
    /// What is wrong.
    pub message: String,
}

impl fmt::Display for FileIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.routine {
            Some(id) => write!(f, "{}: routine {id}: {}", self.file.display(), self.message),
            None => write!(f, "{}: {}", self.file.display(), self.message),
        }
    }
}

/// A file that parsed and passed validation.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedFile {
    /// The file.
    pub path: PathBuf,
    /// Its content.
    pub doc: YamlDoc,
    /// Non-fatal issues.
    pub warnings: Vec<FileIssue>,
}

/// The outcome of [`SqliteStore::load_dir`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoadReport {
    /// Files that were loaded, in load order.
    pub files: Vec<PathBuf>,
    /// App maps stored, by app.
    pub maps: Vec<AppId>,
    /// Routines stored in the routine table, from routine and list files.
    /// Routines inside maps are not listed here: they stay in their map.
    pub routines: Vec<RoutineId>,
    /// Non-fatal issues of loaded files.
    pub warnings: Vec<FileIssue>,
    /// Files that were not loaded, and why. A file with any error is not
    /// loaded at all.
    pub errors: Vec<FileIssue>,
}

impl LoadReport {
    /// True when every file loaded.
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Parses one YAML document into a map or routines, exactly as written. No
/// validation beyond the shape of the types, and no [`apply_trust`].
pub fn parse_yaml(text: &str) -> Result<YamlDoc, String> {
    let value: Value = serde_yaml_ng::from_str(text).map_err(|e| e.to_string())?;
    // Parse the typed form from the text again, so errors keep their line
    // and column.
    match value {
        Value::Mapping(m) if m.contains_key("bundle_id") => serde_yaml_ng::from_str::<AppMap>(text)
            .map(|m| YamlDoc::Map(Box::new(m)))
            .map_err(|e| format!("app map: {e}")),
        Value::Mapping(_) => serde_yaml_ng::from_str::<Routine>(text)
            .map(|r| YamlDoc::Routines(vec![r]))
            .map_err(|e| format!("routine: {e}")),
        Value::Sequence(_) => serde_yaml_ng::from_str::<Vec<Routine>>(text)
            .map(YamlDoc::Routines)
            .map_err(|e| format!("routine list: {e}")),
        Value::Null => Err("empty document".into()),
        _ => Err("expected an app map, a routine or a list of routines".into()),
    }
}

/// Validates a parsed document. Returns `(warnings, errors)`.
///
/// Every routine is checked with [`Routine::validate`], and duplicate ids in
/// one file are an error. For a map, the `app` and `bundle_id` must not be
/// empty, every landmark shortcut must parse as a key chord, and every state
/// `detect` must parse as a predicate.
pub fn check_doc(path: &Path, doc: &YamlDoc) -> (Vec<FileIssue>, Vec<FileIssue>) {
    let issue = |routine: Option<&RoutineId>, message: String| FileIssue {
        file: path.to_owned(),
        routine: routine.cloned(),
        message,
    };
    let mut warnings = Vec::new();
    let mut errors = Vec::new();

    let routines = match doc {
        YamlDoc::Routines(rs) => rs.as_slice(),
        YamlDoc::Map(map) => {
            if map.app.as_str().trim().is_empty() {
                errors.push(issue(None, "app is empty".into()));
            }
            if map.bundle_id.trim().is_empty() {
                errors.push(issue(None, "bundle_id is empty".into()));
            }
            for lm in &map.landmarks {
                if let Some(chord) = &lm.shortcut {
                    if let Err(e) = chord.parse::<KeyChord>() {
                        errors.push(issue(None, format!("landmark {}: shortcut: {e}", lm.name)));
                    }
                }
            }
            for st in &map.states {
                if let Err(e) = st.detect.parse::<Predicate>() {
                    errors.push(issue(None, format!("state {}: detect: {e}", st.name)));
                }
            }
            map.routines.as_slice()
        }
    };

    let mut seen = HashSet::new();
    for r in routines {
        if !seen.insert(&r.id) {
            errors.push(issue(Some(&r.id), "duplicate routine id in file".into()));
        }
        for i in r.validate() {
            if i.fatal {
                errors.push(issue(Some(&r.id), i.message));
            } else {
                warnings.push(issue(Some(&r.id), i.message));
            }
        }
    }
    (warnings, errors)
}

/// [`parse_yaml_file_with_trust`] with [`Trust::External`].
pub fn parse_yaml_file(path: &Path) -> Result<ParsedFile, Vec<FileIssue>> {
    parse_yaml_file_with_trust(path, Trust::External)
}

/// Reads and parses one file, applies [`apply_trust`], then validates the
/// result with [`check_doc`]. Any error rejects the whole file.
///
/// Validation runs after the trust overrides, so it checks what would be
/// stored: for example a bundled standalone `learned` routine marked
/// `active` is rejected, because its promotion was reset.
pub fn parse_yaml_file_with_trust(path: &Path, trust: Trust) -> Result<ParsedFile, Vec<FileIssue>> {
    let fail = |message: String| {
        vec![FileIssue {
            file: path.to_owned(),
            routine: None,
            message,
        }]
    };
    let text = std::fs::read_to_string(path).map_err(|e| fail(format!("cannot read: {e}")))?;
    let mut doc = parse_yaml(&text).map_err(fail)?;
    apply_trust(&mut doc, trust);
    let (warnings, errors) = check_doc(path, &doc);
    if errors.is_empty() {
        Ok(ParsedFile {
            path: path.to_owned(),
            doc,
            warnings,
        })
    } else {
        Err(errors)
    }
}

fn is_yaml(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("yaml") || e.eq_ignore_ascii_case("yml"))
}

/// Collects YAML files under `dir`, sorted, recursing into subdirectories.
/// Symlinked directories are not followed.
fn collect(dir: &Path, files: &mut Vec<PathBuf>, errors: &mut Vec<FileIssue>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => {
            errors.push(FileIssue {
                file: dir.to_owned(),
                routine: None,
                message: format!("cannot read directory: {e}"),
            });
            return;
        }
    };
    let mut paths: Vec<(PathBuf, bool)> = entries
        .filter_map(Result::ok)
        .map(|e| {
            let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
            (e.path(), is_dir)
        })
        .collect();
    paths.sort();
    for (path, is_dir) in paths {
        if is_dir {
            collect(&path, files, errors);
        } else if is_yaml(&path) && path.is_file() {
            files.push(path);
        }
    }
}

impl SqliteStore {
    /// [`SqliteStore::load_dir_with_trust`] with [`Trust::External`], the
    /// safe default.
    pub fn load_dir(&self, dir: &Path) -> Result<LoadReport, StoreError> {
        self.load_dir_with_trust(dir, Trust::External)
    }

    /// Loads every `*.yaml` and `*.yml` file under `dir`, recursively, in
    /// path order.
    ///
    /// Maps go to the app map table, routine and list files to the routine
    /// table. A file with any fatal issue is not loaded at all and is listed
    /// in [`LoadReport::errors`]; the other files still load. Fails only when
    /// `dir` itself cannot be read.
    ///
    /// Every file goes through [`parse_yaml_file_with_trust`] with `trust`,
    /// so stored routines carry the overrides of [`apply_trust`]. Use
    /// [`Trust::Bundled`] only for the `maps/` directory shipped with Reflex.
    pub fn load_dir_with_trust(&self, dir: &Path, trust: Trust) -> Result<LoadReport, StoreError> {
        if !dir.is_dir() {
            return Err(StoreError::NotFound(format!("directory {}", dir.display())));
        }
        std::fs::read_dir(dir).map_err(|e| engine(format!("{}: {e}", dir.display())))?;

        let mut report = LoadReport::default();
        let mut files = Vec::new();
        collect(dir, &mut files, &mut report.errors);

        for path in files {
            let parsed = match parse_yaml_file_with_trust(&path, trust) {
                Ok(p) => p,
                Err(errs) => {
                    report.errors.extend(errs);
                    continue;
                }
            };
            let stored = match &parsed.doc {
                YamlDoc::Map(map) => self
                    .put_app_map(map)
                    .map(|()| report.maps.push(map.app.clone())),
                YamlDoc::Routines(rs) => self
                    .put_routines(rs)
                    .map(|()| report.routines.extend(rs.iter().map(|r| r.id.clone()))),
            };
            match stored {
                Ok(()) => {
                    report.files.push(path);
                    report.warnings.extend(parsed.warnings);
                }
                Err(e) => report.errors.push(FileIssue {
                    file: path,
                    routine: None,
                    message: e.to_string(),
                }),
            }
        }
        Ok(report)
    }
}
