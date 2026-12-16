//! The vocabulary (decision D35): terms the speech model may mishear, their
//! spoken forms and the aliases learned for them.
//!
//! Storage rules:
//!
//! - One row per `(canonical, source)`. The same canonical from two sources
//!   is two rows, so each source adds and removes its own; [`vocabulary`]
//!   merges them into one [`Term`] per canonical (see
//!   [`SqliteStore::vocabulary`] for the merge rule).
//! - Aliases belong to a canonical, not to a row, and a `heard` string maps
//!   to one canonical only.
//! - On-screen terms are never stored ([`TermSource::may_be_stored`]).
//! - Nothing here holds a path: a project is recorded as a hash of its
//!   directory.
//!
//! [`vocabulary`]: SqliteStore::vocabulary

use crate::sqlite::{engine, from_json, to_json, SqliteStore};
use crate::yaml::{read_limited, FileIssue};
use reflex_types::{Alias, AliasOrigin, StoreError, Term, TermSource};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Generates the spoken forms of a term when it is first added. Owned by
/// the caller (the generator lives in `reflex-match`).
pub type SpokenForms<'a> = &'a dyn Fn(&str) -> Vec<String>;

/// One stored row of a canonical.
struct SourceRow {
    source: TermSource,
    forms: Vec<String>,
    last_used: Option<u64>,
    extra_forms: bool,
}

/// The most terms [`project_terms`] returns.
pub const MAX_PROJECT_TERMS: usize = 500;

/// The confidence of a hand-written alias. It is pinned: an undo never
/// lowers it.
pub const HAND_WRITTEN_CONFIDENCE: f32 = 1.0;

/// The order in which a canonical's sources decide the merged term's
/// source: the first wins. A source that may not leave the machine always
/// ranks above one that may (decided by
/// [`TermSource::may_leave_the_machine_for_spoken_forms`], so a new private
/// source can never lose to a public one); within each group, this list,
/// then any source not listed.
const SOURCE_ORDER: [TermSource; 5] = [
    TermSource::User,
    TermSource::Entity,
    TermSource::ProjectName,
    TermSource::InstalledApp,
    TermSource::Project,
];

/// The merge rank of a source: lower wins.
fn rank(s: TermSource) -> (bool, usize) {
    (
        s.may_leave_the_machine_for_spoken_forms(),
        SOURCE_ORDER
            .iter()
            .position(|o| *o == s)
            .unwrap_or(SOURCE_ORDER.len()),
    )
}

/// The rows of every canonical, each group sorted by [`rank`].
fn rows_by_canonical(c: &Connection) -> Result<BTreeMap<String, Vec<SourceRow>>, StoreError> {
    let mut stmt = c
        .prepare("SELECT canonical, source, spoken_forms, last_used, extra_forms FROM terms")
        .map_err(engine)?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<i64>>(3)?,
                r.get::<_, bool>(4)?,
            ))
        })
        .map_err(engine)?;
    let mut by: BTreeMap<String, Vec<SourceRow>> = BTreeMap::new();
    for row in rows {
        let (canonical, src, forms, last, extra) = row.map_err(engine)?;
        by.entry(canonical).or_default().push(SourceRow {
            source: source_from(src)?,
            forms: from_json(&forms)?,
            last_used: last.map(|v| v.max(0) as u64),
            extra_forms: extra,
        });
    }
    for rows in by.values_mut() {
        rows.sort_by_key(|r| rank(r.source));
    }
    Ok(by)
}

/// One canonical's rows merged into a term, without aliases.
fn merge(canonical: String, rows: &[SourceRow]) -> Term {
    Term {
        canonical,
        spoken_forms: clean_forms(rows.iter().flat_map(|r| r.forms.iter().cloned())),
        aliases: Vec::new(),
        source: rows[0].source,
        last_used: rows.iter().filter_map(|r| r.last_used).max(),
    }
}

fn source_text(s: TermSource) -> Result<String, StoreError> {
    match serde_json::to_value(s).map_err(engine)? {
        serde_json::Value::String(t) => Ok(t),
        other => Ok(other.to_string()),
    }
}

fn source_from(text: String) -> Result<TermSource, StoreError> {
    serde_json::from_value(serde_json::Value::String(text))
        .map_err(|e| engine(format!("corrupt term: {e}")))
}

fn origin_text(o: AliasOrigin) -> Result<String, StoreError> {
    match serde_json::to_value(o).map_err(engine)? {
        serde_json::Value::String(t) => Ok(t),
        other => Ok(other.to_string()),
    }
}

/// Lower case, runs of whitespace made one space.
fn norm(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Normalized, non-empty, without duplicates, in order.
fn clean_forms(forms: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    forms
        .into_iter()
        .map(|f| norm(&f))
        .filter(|f| !f.is_empty() && seen.insert(f.clone()))
        .collect()
}

fn refuse_unstored(source: TermSource) -> Result<(), StoreError> {
    if source.may_be_stored() {
        Ok(())
    } else {
        Err(StoreError::Invalid(format!(
            "{} terms are never stored: they live in memory in the app only",
            source_text(source)?
        )))
    }
}

fn bump(c: &Connection) -> Result<(), StoreError> {
    c.execute("UPDATE vocab_version SET version = version + 1", [])
        .map_err(engine)?;
    Ok(())
}

fn has_rows(c: &Connection, canonical: &str) -> Result<bool, StoreError> {
    c.query_row(
        "SELECT EXISTS (SELECT 1 FROM terms WHERE canonical = ?1)",
        [canonical],
        |r| r.get(0),
    )
    .map_err(engine)
}

fn not_found(canonical: &str) -> StoreError {
    StoreError::NotFound(format!("term {canonical:?}"))
}

/// Inserts a row when `(canonical, source)` is new, with the generated
/// forms; an existing row only loses its stale mark. Returns true when
/// inserted.
fn ensure_term(
    c: &Connection,
    canonical: &str,
    source: TermSource,
    spoken: SpokenForms<'_>,
) -> Result<bool, StoreError> {
    let src = source_text(source)?;
    let exists: bool = c
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM terms WHERE canonical = ?1 AND source = ?2)",
            params![canonical, src],
            |r| r.get(0),
        )
        .map_err(engine)?;
    if exists {
        c.execute(
            "UPDATE terms SET stale = 0 WHERE canonical = ?1 AND source = ?2",
            params![canonical, src],
        )
        .map_err(engine)?;
        return Ok(false);
    }
    let forms = clean_forms(spoken(canonical));
    c.execute(
        "INSERT INTO terms (canonical, source, spoken_forms) VALUES (?1, ?2, ?3)",
        params![canonical, src, to_json(&forms)?],
    )
    .map_err(engine)?;
    Ok(true)
}

/// Applies the removal rule to one row whose source no longer has it: kept
/// and marked stale when its canonical has learned aliases or the row has a
/// last use, deleted otherwise (with the canonical's aliases once no row is
/// left).
fn retire(c: &Connection, canonical: &str, src: &str) -> Result<(), StoreError> {
    let used: bool = c
        .query_row(
            "SELECT last_used IS NOT NULL FROM terms WHERE canonical = ?1 AND source = ?2",
            params![canonical, src],
            |r| r.get(0),
        )
        .map_err(engine)?;
    let learned: bool = c
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM term_aliases WHERE canonical = ?1
             AND origin <> 'hand_written')",
            [canonical],
            |r| r.get(0),
        )
        .map_err(engine)?;
    if used || learned {
        c.execute(
            "UPDATE terms SET stale = 1 WHERE canonical = ?1 AND source = ?2",
            params![canonical, src],
        )
        .map_err(engine)?;
    } else {
        c.execute(
            "DELETE FROM terms WHERE canonical = ?1 AND source = ?2",
            params![canonical, src],
        )
        .map_err(engine)?;
        if !has_rows(c, canonical)? {
            c.execute("DELETE FROM term_aliases WHERE canonical = ?1", [canonical])
                .map_err(engine)?;
        }
    }
    Ok(())
}

/// Makes the rows of `source` match `wanted`: new names are added (forms
/// generated once), names gone are retired. Not for [`TermSource::Project`],
/// which is kept per project.
pub(crate) fn sync_source(
    c: &Connection,
    source: TermSource,
    wanted: &[String],
    spoken: SpokenForms<'_>,
) -> Result<(), StoreError> {
    let src = source_text(source)?;
    let wanted: Vec<String> = {
        let mut seen = HashSet::new();
        wanted
            .iter()
            .map(|w| w.trim().to_owned())
            .filter(|w| !w.is_empty() && seen.insert(w.clone()))
            .collect()
    };
    let keep: HashSet<&str> = wanted.iter().map(String::as_str).collect();
    let mut changed = false;
    for name in &wanted {
        changed |= ensure_term(c, name, source, spoken)?;
    }
    let stored: Vec<(String, bool)> = {
        let mut stmt = c
            .prepare("SELECT canonical, stale FROM terms WHERE source = ?1")
            .map_err(engine)?;
        let rows = stmt
            .query_map([&src], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(engine)?;
        rows.collect::<Result<_, _>>().map_err(engine)?
    };
    for (canonical, stale) in stored {
        if !keep.contains(canonical.as_str()) && !stale {
            retire(c, &canonical, &src)?;
            changed = true;
        }
    }
    if changed {
        bump(c)?;
    }
    Ok(())
}

/// Makes the hand-written aliases match `wanted` (`(heard, canonical)`).
/// A hand-written alias replaces a learned one with the same `heard`; when
/// two hand-written ones share it the first wins. Returns warnings.
pub(crate) fn sync_hand_written(
    c: &Connection,
    wanted: &[(String, String)],
    file: &Path,
) -> Result<Vec<FileIssue>, StoreError> {
    let mut warnings = Vec::new();
    let before: Vec<(String, String)> = {
        let mut stmt = c
            .prepare("SELECT heard, canonical FROM term_aliases WHERE origin = 'hand_written'")
            .map_err(engine)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(engine)?;
        rows.collect::<Result<_, _>>().map_err(engine)?
    };
    c.execute("DELETE FROM term_aliases WHERE origin = 'hand_written'", [])
        .map_err(engine)?;
    let mut taken: HashMap<String, String> = HashMap::new();
    let mut after = Vec::new();
    for (heard, canonical) in wanted {
        let heard = norm(heard);
        if heard.is_empty() || norm(canonical) == heard {
            continue;
        }
        if let Some(first) = taken.get(&heard) {
            if first != canonical {
                warnings.push(FileIssue::new(
                    file,
                    format!(
                        "alias {heard:?} of {canonical} ignored: it is already an alias of {first}"
                    ),
                ));
            }
            continue;
        }
        let owner: Option<String> = c
            .query_row(
                "SELECT canonical FROM term_aliases WHERE heard = ?1",
                [&heard],
                |r| r.get(0),
            )
            .optional()
            .map_err(engine)?;
        if let Some(owner) = owner.filter(|o| o != canonical) {
            warnings.push(FileIssue::new(
                file,
                format!("alias {heard:?} now means {canonical}; it was learned for {owner}"),
            ));
        }
        c.execute(
            "INSERT INTO term_aliases (heard, canonical, confidence, origin)
             VALUES (?1, ?2, ?3, 'hand_written')
             ON CONFLICT (heard) DO UPDATE SET canonical = excluded.canonical,
                 confidence = excluded.confidence, origin = excluded.origin",
            params![heard, canonical, HAND_WRITTEN_CONFIDENCE],
        )
        .map_err(engine)?;
        taken.insert(heard.clone(), canonical.clone());
        after.push((heard, canonical.clone()));
    }
    let mut a = after.clone();
    let mut b = before;
    a.sort();
    b.sort();
    if a != b {
        bump(c)?;
    }
    Ok(warnings)
}

/// Makes the rows of one project source list project `key` exactly for
/// `wanted`; a row no project lists any more is retired. Returns true when
/// the vocabulary changed.
fn sync_project_source(
    c: &Connection,
    key: &str,
    source: TermSource,
    wanted: &HashSet<&str>,
    spoken: SpokenForms<'_>,
) -> Result<bool, StoreError> {
    let src = source_text(source)?;
    let key = key.to_owned();
    let mut changed = false;
    for name in wanted {
        changed |= ensure_term(c, name, source, spoken)?;
        let projects: String = c
            .query_row(
                "SELECT projects FROM terms WHERE canonical = ?1 AND source = ?2",
                params![name, src],
                |r| r.get(0),
            )
            .map_err(engine)?;
        let mut projects: Vec<String> = from_json(&projects)?;
        if !projects.contains(&key) {
            projects.push(key.clone());
            c.execute(
                "UPDATE terms SET projects = ?1 WHERE canonical = ?2 AND source = ?3",
                params![to_json(&projects)?, name, src],
            )
            .map_err(engine)?;
        }
    }
    let rows: Vec<(String, String)> = {
        let mut stmt = c
            .prepare("SELECT canonical, projects FROM terms WHERE source = ?1")
            .map_err(engine)?;
        let rows = stmt
            .query_map([&src], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(engine)?;
        rows.collect::<Result<_, _>>().map_err(engine)?
    };
    for (canonical, projects) in rows {
        let mut projects: Vec<String> = from_json(&projects)?;
        if wanted.contains(canonical.as_str()) || !projects.contains(&key) {
            continue;
        }
        projects.retain(|p| p != &key);
        c.execute(
            "UPDATE terms SET projects = ?1 WHERE canonical = ?2 AND source = ?3",
            params![to_json(&projects)?, canonical, src],
        )
        .map_err(engine)?;
        if projects.is_empty() {
            retire(c, &canonical, &src)?;
            changed = true;
        }
    }
    Ok(changed)
}

/// A stable 64-bit FNV-1a hash, in hex. Used to record a project without
/// its path. It is a pseudonym, not a secret: a known path hashes to the
/// same value.
fn fnv1a(text: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// The key a project directory is recorded under: a hash of its
/// canonical path. The path itself is never stored.
pub fn project_key(dir: &Path) -> String {
    let path = dir.canonicalize().unwrap_or_else(|_| dir.to_owned());
    fnv1a(&path.to_string_lossy())
}

impl SqliteStore {
    /// Every stored term, one per canonical, ordered by canonical. Two
    /// queries; meant to be called when [`SqliteStore::vocabulary_version`]
    /// changed, not per request.
    ///
    /// Merge rule for a canonical stored by several sources: the source is
    /// the highest ranked that has it: any source that may not leave the
    /// machine above any that may, then user, entity, project name,
    /// installed app, project (the stricter privacy reading first); the spoken forms are the union, in
    /// that order; `last_used` is the latest; aliases belong to the
    /// canonical. Stale terms (gone from their source but kept for their
    /// learned aliases or use) are included.
    pub fn vocabulary(&self) -> Result<Vec<Term>, StoreError> {
        let conn = self.conn();
        let by = rows_by_canonical(&conn)?;
        let mut aliases: HashMap<String, Vec<Alias>> = HashMap::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT heard, canonical, confidence, origin FROM term_aliases ORDER BY heard",
                )
                .map_err(engine)?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, f64>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })
                .map_err(engine)?;
            for row in rows {
                let (heard, canonical, confidence, origin) = row.map_err(engine)?;
                let learned_from: AliasOrigin =
                    serde_json::from_value(serde_json::Value::String(origin))
                        .map_err(|e| engine(format!("corrupt alias: {e}")))?;
                aliases.entry(canonical).or_default().push(Alias {
                    heard,
                    confidence: confidence as f32,
                    learned_from,
                });
            }
        }
        Ok(by
            .into_iter()
            .map(|(canonical, rows)| {
                let mut t = merge(canonical, &rows);
                t.aliases = aliases.remove(&t.canonical).unwrap_or_default();
                t
            })
            .collect())
    }

    /// A number that changes whenever [`SqliteStore::vocabulary`] would
    /// return something else, except `last_used` (moved by
    /// [`SqliteStore::touch_term`] on every successful request, which would
    /// otherwise force a rebuild per request). Rebuild the corrector's
    /// index when it changed.
    pub fn vocabulary_version(&self) -> Result<u64, StoreError> {
        self.conn()
            .query_row("SELECT version FROM vocab_version", [], |r| {
                r.get::<_, i64>(0)
            })
            .map(|v| v.max(0) as u64)
            .map_err(engine)
    }

    /// Stores a term of the user's (or any storable source) with the spoken
    /// forms it carries. Returns false, changing nothing, when the
    /// `(canonical, source)` row exists: forms are never regenerated.
    /// `Invalid` for an on-screen term or an empty canonical. Its aliases
    /// and `last_used` are not read: use [`SqliteStore::add_alias`] and
    /// [`SqliteStore::touch_term`].
    pub fn add_term(&self, term: &Term) -> Result<bool, StoreError> {
        refuse_unstored(term.source)?;
        let canonical = term.canonical.trim();
        if canonical.is_empty() {
            return Err(StoreError::Invalid("a term needs a canonical form".into()));
        }
        let forms = term.spoken_forms.clone();
        self.write(|c| {
            let added = ensure_term(c, canonical, term.source, &|_| forms.clone())?;
            if added {
                bump(c)?;
            }
            Ok(added)
        })
    }

    /// Records the terms of one project ([`project_terms`]) under
    /// [`project_key`] of `dir`: new names get their spoken forms once, and
    /// names this project no longer has leave it (a term no project has is
    /// retired: kept as stale when it has learned aliases or a use, else
    /// removed). Terms of other projects are kept. Takes terms of source
    /// project and project name, each kept under its own source; `Invalid`
    /// for any other source.
    pub fn set_project_terms(
        &self,
        dir: &Path,
        terms: &[Term],
        spoken: SpokenForms<'_>,
    ) -> Result<(), StoreError> {
        const PROJECT_SOURCES: [TermSource; 2] = [TermSource::Project, TermSource::ProjectName];
        if let Some(t) = terms.iter().find(|t| !PROJECT_SOURCES.contains(&t.source)) {
            refuse_unstored(t.source)?;
            return Err(StoreError::Invalid(format!(
                "term {:?} is not a project term",
                t.canonical
            )));
        }
        let key = project_key(dir);
        self.write(|c| {
            let mut changed = false;
            for source in PROJECT_SOURCES {
                let wanted: HashSet<&str> = terms
                    .iter()
                    .filter(|t| t.source == source)
                    .map(|t| t.canonical.trim())
                    .filter(|t| !t.is_empty())
                    .collect();
                changed |= sync_project_source(c, &key, source, &wanted, spoken)?;
            }
            if changed {
                bump(c)?;
            }
            Ok(())
        })
    }

    /// Terms whose spoken forms may be made by a cloud model and have not
    /// had extra forms added yet, merged as [`SqliteStore::vocabulary`]
    /// merges them (without aliases), optionally only those whose merged
    /// source is `source`.
    ///
    /// A canonical with any row from a source for which
    /// [`TermSource::may_leave_the_machine_for_spoken_forms`] is false is
    /// never returned, whatever its other rows: a name that is both a person
    /// and an app is a person's name.
    pub fn terms_without_extra_forms(
        &self,
        source: Option<TermSource>,
    ) -> Result<Vec<Term>, StoreError> {
        let by = rows_by_canonical(&self.conn())?;
        Ok(by
            .into_iter()
            .filter(|(_, rows)| {
                rows.iter()
                    .all(|r| r.source.may_leave_the_machine_for_spoken_forms())
                    && rows.iter().any(|r| !r.extra_forms)
            })
            .map(|(canonical, rows)| merge(canonical, &rows))
            .filter(|t| source.is_none_or(|s| t.source == s))
            .collect())
    }

    /// Adds spoken forms (normalized, without duplicates) to every row of
    /// `canonical` and marks them as having their extra forms, so
    /// [`SqliteStore::terms_without_extra_forms`] no longer lists them.
    /// `NotFound` when no term has that canonical.
    pub fn add_spoken_forms(&self, canonical: &str, forms: &[String]) -> Result<(), StoreError> {
        self.write(|c| {
            let rows: Vec<(String, String)> = {
                let mut stmt = c
                    .prepare("SELECT source, spoken_forms FROM terms WHERE canonical = ?1")
                    .map_err(engine)?;
                let rows = stmt
                    .query_map([canonical], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map_err(engine)?;
                rows.collect::<Result<_, _>>().map_err(engine)?
            };
            if rows.is_empty() {
                return Err(not_found(canonical));
            }
            for (src, old) in rows {
                let old: Vec<String> = from_json(&old)?;
                let merged = clean_forms(old.into_iter().chain(forms.iter().cloned()));
                c.execute(
                    "UPDATE terms SET spoken_forms = ?1, extra_forms = 1
                     WHERE canonical = ?2 AND source = ?3",
                    params![to_json(&merged)?, canonical, src],
                )
                .map_err(engine)?;
            }
            bump(c)
        })
    }

    /// Adds or updates an alias of a stored term. `heard` is normalized
    /// (lower case, single spaces). Returns `Ok(None)` when stored, and
    /// `Ok(Some(owner))`, storing nothing, when `heard` already means
    /// another canonical: the caller decides, and may
    /// [`SqliteStore::remove_alias`] first. A hand-written alias is never
    /// replaced by a learned one of the same canonical. `NotFound` when the
    /// term is not stored (on-screen terms never are); `Invalid` for an
    /// empty `heard` or a confidence outside 0..=1.
    pub fn add_alias(&self, canonical: &str, alias: &Alias) -> Result<Option<String>, StoreError> {
        let heard = norm(&alias.heard);
        if heard.is_empty() {
            return Err(StoreError::Invalid("an alias needs a heard string".into()));
        }
        if !(0.0..=1.0).contains(&alias.confidence) {
            return Err(StoreError::Invalid(format!(
                "alias confidence {} is outside 0..=1",
                alias.confidence
            )));
        }
        let origin = origin_text(alias.learned_from)?;
        let confidence = if alias.learned_from == AliasOrigin::HandWritten {
            HAND_WRITTEN_CONFIDENCE
        } else {
            alias.confidence
        };
        self.write(|c| {
            if !has_rows(c, canonical)? {
                return Err(not_found(canonical));
            }
            let owner: Option<(String, String)> = c
                .query_row(
                    "SELECT canonical, origin FROM term_aliases WHERE heard = ?1",
                    [&heard],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(engine)?;
            match owner {
                Some((owner, _)) if owner != canonical => return Ok(Some(owner)),
                Some((_, o)) if o == "hand_written" => return Ok(None),
                _ => {}
            }
            c.execute(
                "INSERT INTO term_aliases (heard, canonical, confidence, origin)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (heard) DO UPDATE SET confidence = excluded.confidence,
                     origin = excluded.origin",
                params![heard, canonical, confidence, origin],
            )
            .map_err(engine)?;
            bump(c)?;
            Ok(None)
        })
    }

    /// Removes an alias whatever it means. Returns true when one was removed.
    pub fn remove_alias(&self, heard: &str) -> Result<bool, StoreError> {
        self.write(|c| {
            let n = c
                .execute("DELETE FROM term_aliases WHERE heard = ?1", [norm(heard)])
                .map_err(engine)?;
            if n > 0 {
                bump(c)?;
            }
            Ok(n > 0)
        })
    }

    /// Sets the confidence of an alias (clamped to 0..=1) and returns the
    /// value kept. A hand-written alias stays at
    /// [`HAND_WRITTEN_CONFIDENCE`]: an undo never lowers it. `NotFound` when
    /// `heard` is not an alias of `canonical`.
    pub fn set_alias_confidence(
        &self,
        canonical: &str,
        heard: &str,
        confidence: f32,
    ) -> Result<f32, StoreError> {
        let heard = norm(heard);
        let confidence = if confidence.is_nan() {
            0.0
        } else {
            confidence.clamp(0.0, 1.0)
        };
        self.write(|c| {
            let origin: Option<String> = c
                .query_row(
                    "SELECT origin FROM term_aliases WHERE heard = ?1 AND canonical = ?2",
                    params![heard, canonical],
                    |r| r.get(0),
                )
                .optional()
                .map_err(engine)?;
            let origin = origin
                .ok_or_else(|| StoreError::NotFound(format!("alias {heard:?} of {canonical:?}")))?;
            if origin == "hand_written" {
                return Ok(HAND_WRITTEN_CONFIDENCE);
            }
            c.execute(
                "UPDATE term_aliases SET confidence = ?1 WHERE heard = ?2",
                params![confidence, heard],
            )
            .map_err(engine)?;
            bump(c)?;
            Ok(confidence)
        })
    }

    /// Records that `canonical` was part of a successful request at `now`
    /// (Unix milliseconds), on every row of it. Does not move
    /// [`SqliteStore::vocabulary_version`]. `NotFound` when not stored.
    pub fn touch_term(&self, canonical: &str, now: u64) -> Result<(), StoreError> {
        self.write(|c| {
            let n = c
                .execute(
                    "UPDATE terms SET last_used = ?1 WHERE canonical = ?2",
                    params![i64::try_from(now).unwrap_or(i64::MAX), canonical],
                )
                .map_err(engine)?;
            if n == 0 {
                return Err(not_found(canonical));
            }
            Ok(())
        })
    }

    /// Forgets what was learned about the vocabulary: every alias that is
    /// not hand-written, every `last_used`, and the stale terms kept only
    /// for those. Terms from the automatic sources and their spoken forms
    /// (including extra forms) stay.
    pub fn forget_vocabulary(&self) -> Result<(), StoreError> {
        self.write(|c| {
            c.execute_batch(
                "DELETE FROM term_aliases WHERE origin <> 'hand_written';
                 UPDATE terms SET last_used = NULL;
                 DELETE FROM terms WHERE stale = 1;
                 DELETE FROM term_aliases WHERE canonical NOT IN (SELECT canonical FROM terms);",
            )
            .map_err(engine)?;
            bump(c)
        })
    }
}

/// Names a term may have: printable, short, no control characters.
fn good_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && name
            .chars()
            .all(|ch| ch.is_alphanumeric() || "._-@/+".contains(ch))
}

/// The package ecosystems [`project_terms`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ecosystem {
    /// `Cargo.toml`.
    Cargo,
    /// `[tool.poetry.*dependencies]` of `pyproject.toml`.
    Poetry,
    /// `package.json`.
    Npm,
    /// PEP 508 requirements: `pyproject.toml` arrays, `requirements.txt`.
    Python,
    /// `go.mod`.
    Go,
    /// `Package.swift`.
    Swift,
}

/// Version requirement text only: no `:`, `/`, `@`, `#` or quotes, so no
/// path, URL, git, alias or tag-with-host can pass.
fn plain_version(spec: &str) -> bool {
    let spec = spec.trim();
    !spec.is_empty()
        && spec
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " .*^~=<>!,-+|".contains(c))
}

/// Splits an inline TOML table body on the commas that are outside
/// brackets and quotes.
fn split_inline(body: &str) -> Vec<&str> {
    let (mut parts, mut depth, mut quote, mut start) = (Vec::new(), 0i32, false, 0);
    for (i, c) in body.char_indices() {
        match c {
            '"' => quote = !quote,
            '[' | '{' if !quote => depth += 1,
            ']' | '}' if !quote => depth -= 1,
            ',' if !quote && depth == 0 => {
                parts.push(&body[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&body[start..]);
    parts.into_iter().filter(|p| !p.trim().is_empty()).collect()
}

/// The inside of a double-quoted TOML string.
fn unquote(v: &str) -> Option<&str> {
    let v = v.trim();
    (v.len() >= 2 && v.starts_with('"') && v.ends_with('"')).then(|| &v[1..v.len() - 1])
}

/// A TOML dependency value that is only a version requirement: a quoted
/// plain version, or an inline table whose keys are all in `allowed` and
/// whose `version` is a quoted plain version.
fn toml_plain(spec: &str, allowed: &[&str]) -> bool {
    let spec = spec.trim();
    if let Some(v) = unquote(spec) {
        return plain_version(v);
    }
    let Some(body) = spec.strip_prefix('{').and_then(|b| b.strip_suffix('}')) else {
        return false;
    };
    let mut has_version = false;
    for part in split_inline(body) {
        let Some((k, v)) = part.split_once('=') else {
            return false;
        };
        let k = k.trim().trim_matches('"');
        if !allowed.contains(&k) {
            return false;
        }
        if k == "version" {
            match unquote(v) {
                Some(v) if plain_version(v) => has_version = true,
                _ => return false,
            }
        }
    }
    has_version
}

/// A PEP 508 requirement that is a name, optional extras, an optional
/// version specifier and an optional environment marker: nothing that
/// points at a URL, a path or a VCS.
fn pep508_plain(name: &str, requirement: &str) -> bool {
    let req = requirement.split(';').next().unwrap_or("").trim();
    let Some(rest) = req.strip_prefix(name) else {
        return false;
    };
    let mut rest = rest.trim_start();
    if let Some(after) = rest.strip_prefix('[') {
        let Some((extras, tail)) = after.split_once(']') else {
            return false;
        };
        if !extras
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " ,-_.".contains(c))
        {
            return false;
        }
        rest = tail;
    }
    rest.trim().is_empty() || plain_version(rest)
}

/// Go modules from vanity domains that each belong to one organisation
/// publishing only open-source modules there. A module on a general host
/// (github.com, gitlab.com, ...) is not on the list: anyone may keep a
/// private repository there, and `GOPRIVATE` cannot be read reliably.
const PUBLIC_GO_PREFIXES: [&str; 5] = [
    "golang.org/x/",
    "google.golang.org/",
    "k8s.io/",
    "sigs.k8s.io/",
    "go.uber.org/",
];

/// The one rule deciding whether a dependency name is labelled a public
/// registry package ([`TermSource::Project`]) rather than
/// [`TermSource::ProjectName`]. The label is local only: since D37 neither
/// source leaves the machine, and "public" means only that no redirect was
/// found, not that the name is proven public. The default is private: only
/// positive evidence makes a name public.
///
/// `registry_clean` is false when the project declares anything that could
/// redirect where this ecosystem's packages come from (a private index or
/// registry, source replacement, workspaces), or a manifest line could not
/// be read: then nothing of that ecosystem is public.
///
/// - Cargo: a quoted plain version, or `{ version, features, optional,
///   default-features }` only.
/// - Poetry: the same, with `extras`, `python`, `markers`,
///   `allow-prereleases`.
/// - npm: an unscoped name with a plain semver range.
/// - Python (PEP 508): name, extras, version specifier and marker only.
/// - Go: a module under [`PUBLIC_GO_PREFIXES`].
/// - Swift: never. A `url:` package may be on any git host, public or not,
///   and no host/owner pair is assumed public.
fn is_public_dependency(eco: Ecosystem, name: &str, spec: &str, registry_clean: bool) -> bool {
    if !registry_clean || !good_name(name) {
        return false;
    }
    match eco {
        Ecosystem::Cargo => toml_plain(
            spec,
            &[
                "version",
                "features",
                "optional",
                "default-features",
                "default_features",
            ],
        ),
        Ecosystem::Poetry => toml_plain(
            spec,
            &[
                "version",
                "extras",
                "optional",
                "python",
                "markers",
                "allow-prereleases",
            ],
        ),
        Ecosystem::Npm => !name.starts_with('@') && plain_version(spec),
        Ecosystem::Python => pep508_plain(name, spec),
        Ecosystem::Go => PUBLIC_GO_PREFIXES
            .iter()
            .any(|p| spec.trim().starts_with(p)),
        Ecosystem::Swift => false,
    }
}

/// What the manifests of a project declare: its own names (always
/// private), its dependencies, and per ecosystem whether nothing redirects
/// where packages come from.
struct Scan {
    own: Vec<String>,
    deps: Vec<(Ecosystem, String, String)>,
    cargo_clean: bool,
    npm_clean: bool,
    python_clean: bool,
    go_clean: bool,
}

impl Scan {
    fn new() -> Self {
        Scan {
            own: Vec::new(),
            deps: Vec::new(),
            cargo_clean: true,
            npm_clean: true,
            python_clean: true,
            go_clean: true,
        }
    }

    fn clean(&self, eco: Ecosystem) -> bool {
        match eco {
            Ecosystem::Cargo => self.cargo_clean,
            Ecosystem::Poetry | Ecosystem::Python => self.python_clean,
            Ecosystem::Npm => self.npm_clean,
            Ecosystem::Go => self.go_clean,
            Ecosystem::Swift => false,
        }
    }

    /// Nothing of `eco` is public from here on.
    fn distrust(&mut self, eco: Ecosystem) {
        match eco {
            Ecosystem::Cargo => self.cargo_clean = false,
            Ecosystem::Poetry | Ecosystem::Python => self.python_clean = false,
            Ecosystem::Npm => self.npm_clean = false,
            Ecosystem::Go => self.go_clean = false,
            Ecosystem::Swift => {}
        }
    }

    fn dep(&mut self, eco: Ecosystem, name: &str, spec: &str) {
        self.deps
            .push((eco, name.trim().to_owned(), spec.trim().to_owned()));
    }

    fn own<'a>(&mut self, names: impl IntoIterator<Item = &'a str>) {
        self.own
            .extend(names.into_iter().map(|n| n.trim().to_owned()));
    }
}

/// Reads names from a manifest's text.
type NameParser = fn(&str, &mut Scan);

/// The leading package name of a requirement, for example `requests` in
/// `requests>=2.0 ; python_version > "3"`.
fn requirement_name(text: &str) -> &str {
    let text = text.trim();
    let end = text
        .find(|ch: char| !(ch.is_alphanumeric() || "._-".contains(ch)))
        .unwrap_or(text.len());
    &text[..end]
}

/// Quoted strings in a text.
fn quoted(text: &str) -> Vec<&str> {
    text.split('"').skip(1).step_by(2).collect()
}

/// One `key = value` of a TOML file, with the table it is in. Multi-line
/// arrays and inline tables are joined into one value.
struct TomlEntry {
    table: String,
    key: String,
    value: String,
}

/// A line-based reading of TOML, enough for dependency tables: comments
/// dropped, `[table]` and `[[table]]` headers, `key = value` pairs, values
/// spanning lines until their brackets balance. Returns the entries, every
/// table header seen, and false when a line was none of those (or a value
/// never closed): the caller then trusts nothing in the file.
fn toml_entries(text: &str) -> (Vec<TomlEntry>, Vec<String>, bool) {
    let mut entries = Vec::new();
    let mut tables = Vec::new();
    let mut table = String::new();
    let mut clean = true;
    let mut open: Option<(String, String, i32)> = None;
    let depth = |v: &str| -> i32 {
        v.chars()
            .map(|c| match c {
                '[' | '{' => 1,
                ']' | '}' => -1,
                _ => 0,
            })
            .sum()
    };
    for raw in text.lines() {
        // A '#' inside a quoted string cuts the line; the value is then
        // unbalanced or not a plain version, which only makes it private.
        let line = raw.split('#').next().unwrap_or("").trim();
        if let Some((key, mut value, d)) = open.take() {
            value.push(' ');
            value.push_str(line);
            let d = d + depth(line);
            if d > 0 {
                open = Some((key, value, d));
            } else {
                entries.push(TomlEntry {
                    table: table.clone(),
                    key,
                    value,
                });
            }
            continue;
        }
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            if !line.ends_with(']') {
                clean = false;
            }
            table = line
                .trim_matches(['[', ']'])
                .split('.')
                .map(|p| p.trim().trim_matches('"'))
                .collect::<Vec<_>>()
                .join(".");
            tables.push(table.clone());
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            clean = false;
            continue;
        };
        let key = key
            .split('.')
            .map(|p| p.trim().trim_matches('"'))
            .collect::<Vec<_>>()
            .join(".");
        let value = value.trim().to_owned();
        let d = depth(&value);
        if d > 0 {
            open = Some((key, value, d));
        } else {
            entries.push(TomlEntry {
                table: table.clone(),
                key,
                value,
            });
        }
    }
    if open.is_some() {
        clean = false;
    }
    (entries, tables, clean)
}

/// Groups dependency entries by name: `name = value` keeps the value,
/// `name.key = value` lines and `[... .name]` tables become one inline
/// table `{ key = value, ... }`. In order of first appearance.
#[derive(Default)]
struct DepSpecs {
    order: Vec<String>,
    plain: HashMap<String, String>,
    parts: HashMap<String, Vec<String>>,
}

impl DepSpecs {
    fn value(&mut self, name: &str, value: &str) {
        self.note(name);
        self.plain.insert(name.to_owned(), value.to_owned());
    }
    fn part(&mut self, name: &str, key: &str, value: &str) {
        self.note(name);
        self.parts
            .entry(name.to_owned())
            .or_default()
            .push(format!("{key} = {value}"));
    }
    fn note(&mut self, name: &str) {
        if !self.order.iter().any(|n| n == name) {
            self.order.push(name.to_owned());
        }
    }
    /// Every dependency with its spec. A name given both ways gets an
    /// empty spec, which no rule accepts.
    fn specs(&self) -> Vec<(String, String)> {
        self.order
            .iter()
            .map(|n| {
                let spec = match (self.plain.get(n), self.parts.get(n)) {
                    (Some(v), None) => v.clone(),
                    (None, Some(p)) => format!("{{ {} }}", p.join(", ")),
                    _ => String::new(),
                };
                (n.clone(), spec)
            })
            .collect()
    }
}

/// Feeds a dependency table entry into `specs`: in a table named `deps`
/// the key is the name; in a table `deps.NAME` the key is a field of NAME.
fn group_dep(specs: &mut DepSpecs, table: &str, deps: &str, e: &TomlEntry) {
    if table == deps {
        match e.key.split_once('.') {
            Some((name, field)) => specs.part(name, field, &e.value),
            None => specs.value(&e.key, &e.value),
        }
    } else if let Some(name) = table.strip_prefix(deps).and_then(|t| t.strip_prefix('.')) {
        specs.part(name, &e.key, &e.value);
    }
}

/// An inline spec that only says `workspace = true` (plus fields that do
/// not change the source).
fn uses_workspace(spec: &str) -> bool {
    spec.trim()
        .strip_prefix('{')
        .and_then(|b| b.strip_suffix('}'))
        .is_some_and(|body| {
            split_inline(body).iter().any(|p| {
                p.split_once('=')
                    .is_some_and(|(k, _)| k.trim() == "workspace")
            })
        })
}

/// Cargo.toml.
fn cargo_names(text: &str, out: &mut Scan) {
    let (entries, tables, clean) = toml_entries(text);
    // Registries, source replacement, and any [patch] or [replace] table
    // (which can swap any crate for another) leave no Cargo name public.
    if !clean
        || tables.iter().any(|t| {
            t == "registries"
                || t.starts_with("registries.")
                || t == "source"
                || t.starts_with("source.")
                || t == "patch"
                || t.starts_with("patch.")
                || t == "replace"
                || t.starts_with("replace.")
        })
    {
        out.cargo_clean = false;
    }
    let mut workspace = DepSpecs::default();
    let mut deps: Vec<DepSpecs> = Vec::new();
    let mut by_table: HashMap<String, usize> = HashMap::new();
    for e in &entries {
        let t = e.table.as_str();
        if t == "package" && e.key == "name" {
            out.own(quoted(&e.value));
        } else if t == "workspace" && e.key == "members" {
            for m in quoted(&e.value) {
                out.own.extend(last_segment(m));
            }
        } else if t == "workspace.dependencies" || t.starts_with("workspace.dependencies.") {
            group_dep(&mut workspace, t, "workspace.dependencies", e);
        } else if let Some(base) = dep_table(t) {
            let i = *by_table.entry(base.to_owned()).or_insert_with(|| {
                deps.push(DepSpecs::default());
                deps.len() - 1
            });
            group_dep(&mut deps[i], t, base, e);
        }
    }
    let ws: HashMap<String, String> = workspace.specs().into_iter().collect();
    for (name, spec) in workspace.specs() {
        out.dep(Ecosystem::Cargo, &name, &spec);
    }
    for (name, spec) in deps.iter().flat_map(DepSpecs::specs) {
        let spec = if uses_workspace(&spec) {
            ws.get(&name).cloned().unwrap_or_default()
        } else {
            spec
        };
        out.dep(Ecosystem::Cargo, &name, &spec);
    }
}

/// The dependency table a table name belongs to: `dependencies`,
/// `dev-dependencies`, `target.'cfg(..)'.build-dependencies`, ... and
/// their `.NAME` sub-tables.
fn dep_table(table: &str) -> Option<&str> {
    if table.ends_with("dependencies") {
        return Some(table);
    }
    let (base, _) = table.rsplit_once('.')?;
    base.ends_with("dependencies").then_some(base)
}

/// pyproject.toml.
fn pyproject_names(text: &str, out: &mut Scan) {
    let (entries, tables, clean) = toml_entries(text);
    let redirects = tables.iter().any(|t| {
        t.starts_with("tool.uv.index")
            || t.starts_with("tool.uv.sources")
            || t.starts_with("tool.poetry.source")
            || t.starts_with("tool.pdm.source")
            || t.starts_with("tool.pip")
    }) || entries.iter().any(|e| {
        e.table.starts_with("tool.uv")
            && [
                "index",
                "index-url",
                "extra-index-url",
                "find-links",
                "sources",
            ]
            .contains(&e.key.split('.').next().unwrap_or(""))
    });
    if !clean || redirects {
        out.python_clean = false;
    }
    let mut poetry: Vec<DepSpecs> = Vec::new();
    let mut by_table: HashMap<String, usize> = HashMap::new();
    for e in &entries {
        let t = e.table.as_str();
        if (t == "project" || t == "tool.poetry") && e.key == "name" {
            out.own(quoted(&e.value));
        } else if t == "project" && e.key == "dependencies"
            || t == "project.optional-dependencies"
            || t == "dependency-groups"
        {
            if e.value.contains('{') {
                // An include-group table or anything else not a string.
                out.python_clean = false;
            }
            for q in quoted(&e.value) {
                let name = requirement_name(q);
                if !name.is_empty() {
                    out.dep(Ecosystem::Python, name, q);
                }
            }
        } else if t.starts_with("tool.poetry") {
            if let Some(base) = dep_table(t) {
                let i = *by_table.entry(base.to_owned()).or_insert_with(|| {
                    poetry.push(DepSpecs::default());
                    poetry.len() - 1
                });
                group_dep(&mut poetry[i], t, base, e);
            }
        }
    }
    for (name, spec) in poetry.iter().flat_map(DepSpecs::specs) {
        if name != "python" {
            out.dep(Ecosystem::Poetry, &name, &spec);
        }
    }
}

/// package.json.
fn package_json_names(text: &str, out: &mut Scan) {
    let Ok(serde_json::Value::Object(root)) = serde_json::from_str::<serde_json::Value>(text)
    else {
        out.npm_clean = false;
        return;
    };
    if let Some(name) = root.get("name").and_then(|v| v.as_str()) {
        out.own([name]);
    }
    if root.get("workspaces").is_some()
        || root
            .get("publishConfig")
            .and_then(|p| p.get("registry"))
            .is_some()
    {
        out.npm_clean = false;
    }
    for table in [
        "dependencies",
        "devDependencies",
        "peerDependencies",
        "optionalDependencies",
    ] {
        if let Some(serde_json::Value::Object(deps)) = root.get(table) {
            for (name, spec) in deps {
                out.dep(Ecosystem::Npm, name, spec.as_str().unwrap_or(""));
            }
        }
    }
}

/// requirements.txt. Any option line (`-r`, `-i`, `-e`, `--index-url`,
/// ...) or line continuation makes every Python name private.
fn requirements_names(text: &str, out: &mut Scan) {
    for line in text.lines() {
        let line = line.split(" #").next().unwrap_or("").trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('-') || line.ends_with('\\') {
            out.python_clean = false;
            continue;
        }
        let name = requirement_name(line);
        if name.is_empty() {
            out.python_clean = false;
        } else {
            out.dep(Ecosystem::Python, name, line);
        }
    }
}

/// The last path segment of a module or URL, without `.git` and without a
/// Go major version suffix such as `/v2`.
fn last_segment(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = path
        .trim()
        .trim_end_matches('/')
        .split(['/', ':'])
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() > 1
        && parts.last().is_some_and(|p| {
            p.len() > 1 && p.starts_with('v') && p[1..].chars().all(|c| c.is_ascii_digit())
        })
    {
        parts.pop();
    }
    parts
        .last()
        .map(|p| p.trim_end_matches(".git").to_owned())
        .filter(|p| !p.is_empty())
}

/// go.mod: required modules, named by their last segment. The module's
/// own name and modules replaced by a local path are the project's own.
fn go_mod_names(text: &str, out: &mut Scan) {
    let mut required: Vec<String> = Vec::new();
    let mut local: HashSet<String> = HashSet::new();
    let mut block: Option<String> = None;
    for line in text.lines() {
        let line = line.split("//").next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let (directive, rest) = match &block {
            Some(_) if line.starts_with(')') => {
                block = None;
                continue;
            }
            Some(d) => (d.clone(), line.to_owned()),
            None => {
                let (d, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
                let rest = rest.trim();
                if rest.starts_with('(') {
                    block = Some(d.to_owned());
                    continue;
                }
                (d.to_owned(), rest.to_owned())
            }
        };
        match directive.as_str() {
            "module" => out.own.extend(last_segment(&rest)),
            "require" => required.extend(rest.split_whitespace().next().map(str::to_owned)),
            "replace" => match rest.split_once("=>") {
                Some((from, to)) => {
                    let to = to.trim();
                    if to.starts_with('.') || to.starts_with('/') {
                        local.extend(from.split_whitespace().next().map(str::to_owned));
                    }
                }
                None => out.go_clean = false,
            },
            "go" | "toolchain" | "exclude" | "retract" | "godebug" | "tool" | "ignore" => {}
            _ => out.go_clean = false,
        }
    }
    for m in required {
        if let Some(n) = last_segment(&m) {
            if local.contains(&m) {
                out.own.push(n);
            } else {
                out.dep(Ecosystem::Go, &n, &m);
            }
        }
    }
}

/// Package.swift: every package dependency, by its `name:` or the last
/// segment of its `url:` or `path:`, and the package's own name. The rule
/// keeps every Swift name private.
fn package_swift_names(text: &str, out: &mut Scan) {
    for line in text.lines() {
        if let Some(i) = line.find("Package(") {
            if let Some(j) = line[i..].find("name:") {
                out.own(quoted(&line[i + j..]).into_iter().take(1));
            }
            continue;
        }
        if !line.contains(".package(") {
            continue;
        }
        let field = |f: &str| {
            line.find(f)
                .and_then(|i| quoted(&line[i..]).first().copied())
        };
        let spec = field("url:").or_else(|| field("path:")).unwrap_or("");
        if let Some(name) = field("name:") {
            out.dep(Ecosystem::Swift, name, spec);
        } else if let Some(n) = last_segment(spec) {
            out.dep(Ecosystem::Swift, &n, spec);
        }
    }
}

/// The repository name of every remote url in a git config.
fn git_remote_names(text: &str, out: &mut Scan) {
    let mut in_remote = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_remote = line.starts_with("[remote ");
            continue;
        }
        if in_remote {
            if let Some((k, v)) = line.split_once('=') {
                if k.trim() == "url" {
                    out.own.extend(last_segment(v));
                }
            }
        }
    }
}

/// Reads a small file directly inside `dir` when it exists. `Err` when it
/// exists but cannot be read safely (a symbolic link, too large, ...).
fn side_file(dir: &Path, rel: &[&str]) -> Result<Option<String>, ()> {
    let mut path = dir.to_owned();
    for (i, part) in rel.iter().enumerate() {
        path.push(part);
        match std::fs::symlink_metadata(&path) {
            Err(_) => return Ok(None),
            Ok(m) if m.file_type().is_symlink() => return Err(()),
            Ok(m) if i + 1 < rel.len() && !m.is_dir() => return Ok(None),
            Ok(_) => {}
        }
    }
    read_limited(&path).map(Some).map_err(drop)
}

/// What [`project_terms_in`] reads besides the project itself, to decide
/// whether a registry may be redirected: the user's home (for user-level
/// registry configuration) and the environment variables that can redirect
/// a registry. Nothing of it is stored.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectEnv {
    /// The home directory. `None`: no user-level file is read, and the
    /// home refusal does not apply.
    pub home: Option<PathBuf>,
    /// Environment variables, by name. Only the names of variables that can
    /// redirect a registry matter; [`ProjectEnv::from_process`] keeps only those.
    pub vars: BTreeMap<String, String>,
}

impl ProjectEnv {
    /// This process's `HOME` and the registry-related environment variables
    /// (plus `CARGO_HOME` and `XDG_CONFIG_HOME`, which say where user-level
    /// files are).
    pub fn from_process() -> Self {
        let home = std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from);
        let vars = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .filter(|(k, _)| {
                redirect_var(k).is_some() || k == "CARGO_HOME" || k == "XDG_CONFIG_HOME"
            })
            .collect();
        ProjectEnv { home, vars }
    }
}

/// The ecosystem an environment variable can redirect, if any. A set,
/// non-empty variable of these makes that ecosystem private.
fn redirect_var(name: &str) -> Option<Ecosystem> {
    let lower = name.to_ascii_lowercase();
    let starts = |prefixes: &[&str]| prefixes.iter().any(|p| name.starts_with(p));
    if starts(&["CARGO_REGISTRIES_", "CARGO_REGISTRY_", "CARGO_SOURCE_"]) {
        Some(Ecosystem::Cargo)
    } else if lower.starts_with("npm_config_") && lower.contains("registr")
        || starts(&[
            "YARN_NPM_REGISTRY",
            "YARN_REGISTRY",
            "YARN_NPM_SCOPES",
            "BUN_CONFIG_REGISTRY",
        ])
    {
        Some(Ecosystem::Npm)
    } else if starts(&[
        "PIP_INDEX_URL",
        "PIP_EXTRA_INDEX_URL",
        "PIP_FIND_LINKS",
        "PIP_CONFIG_FILE",
        "UV_INDEX",
        "UV_DEFAULT_INDEX",
        "UV_EXTRA_INDEX_URL",
        "UV_FIND_LINKS",
        "UV_CONFIG_FILE",
        "POETRY_REPOSITORIES_",
        "POETRY_SOURCE",
        "PDM_PYPI_URL",
    ]) {
        Some(Ecosystem::Python)
    } else if starts(&[
        "GOPRIVATE",
        "GONOSUMDB",
        "GONOPROXY",
        "GOPROXY",
        "GOINSECURE",
        "GOENV",
    ]) {
        Some(Ecosystem::Go)
    } else {
        None
    }
}

/// Words that, in a registry configuration file of an ecosystem, show a
/// redirect. Matched case-insensitively.
fn redirect_words(eco: Ecosystem) -> &'static [&'static str] {
    match eco {
        Ecosystem::Cargo => &["registr", "source", "replace-with", "patch"],
        Ecosystem::Npm => &["registr", "scope"],
        Ecosystem::Poetry | Ecosystem::Python => {
            &["index", "find-links", "find_links", "repositor", "source"]
        }
        Ecosystem::Go => &[
            "goprivate",
            "gonosumdb",
            "gonoproxy",
            "goproxy",
            "goinsecure",
        ],
        Ecosystem::Swift => &[],
    }
}

/// Registry configuration files looked for in the project directory and
/// each ancestor up to the repository root. `true`: the file's mere
/// presence counts as a redirect.
const PROJECT_REDIRECT_FILES: [(&[&str], Ecosystem, bool); 12] = [
    (&[".cargo", "config.toml"], Ecosystem::Cargo, false),
    (&[".cargo", "config"], Ecosystem::Cargo, false),
    (&[".npmrc"], Ecosystem::Npm, false),
    (&[".yarnrc.yml"], Ecosystem::Npm, false),
    (&[".yarnrc"], Ecosystem::Npm, false),
    (&["bunfig.toml"], Ecosystem::Npm, false),
    (&["pnpm-workspace.yaml"], Ecosystem::Npm, true),
    (&["uv.toml"], Ecosystem::Python, true),
    (&["poetry.toml"], Ecosystem::Python, true),
    (&["pip.conf"], Ecosystem::Python, true),
    (&["pip.ini"], Ecosystem::Python, true),
    (&["go.env"], Ecosystem::Go, true),
];

/// Applies one registry configuration file: present and showing a redirect
/// (or present at all when `presence`), or present but unreadable, makes
/// `eco` private. Only the decision is kept, never the content.
fn check_redirect_file(scan: &mut Scan, base: &Path, rel: &[&str], eco: Ecosystem, presence: bool) {
    match side_file(base, rel) {
        Ok(None) => {}
        Ok(Some(text)) => {
            let text = text.to_lowercase();
            if presence || redirect_words(eco).iter().any(|w| text.contains(w)) {
                scan.distrust(eco);
            }
        }
        Err(()) => scan.distrust(eco),
    }
}

/// The directories whose registry configuration applies to `real`: itself,
/// then each ancestor up to the repository root (the nearest ancestor
/// holding `.git`), never above `home`. Without a repository root above
/// it, only `real`.
fn config_levels(real: &Path, home: Option<&Path>) -> Vec<PathBuf> {
    let mut levels = vec![real.to_owned()];
    let mut at = real;
    loop {
        if std::fs::symlink_metadata(at.join(".git")).is_ok() || Some(at) == home {
            return levels;
        }
        match at.parent() {
            Some(up) => {
                levels.push(up.to_owned());
                at = up;
            }
            None => return vec![real.to_owned()],
        }
    }
}

/// [`project_terms_in`] with [`ProjectEnv::from_process`].
pub fn project_terms(dir: &Path) -> Result<Vec<Term>, String> {
    project_terms_in(dir, &ProjectEnv::from_process())
}

/// The terms of a project directory: names of dependencies that are
/// public registry packages (by one rule, `is_public_dependency`: private unless
/// nothing could redirect where they come from) as [`TermSource::Project`],
/// and everything else as [`TermSource::ProjectName`], local only: the
/// project's own names (the directory, the remotes' repositories in
/// `.git/config`, the package names its manifests declare, workspace
/// members) and every dependency without positive evidence of a public
/// registry. A name found both ways is private.
///
/// Names come only from `Cargo.toml`, `package.json`, `pyproject.toml`,
/// `requirements.txt`, `go.mod` and `Package.swift` at the top of `dir`, and
/// `.git/config` there. To decide public or private, and for nothing else,
/// it also reads registry configuration files, keeping no path and no
/// content: in `dir` and each ancestor up to the repository root (never
/// above home), `.cargo/config(.toml)`, `.npmrc`, `.yarnrc(.yml)`,
/// `bunfig.toml`, `pnpm-workspace.yaml`, `uv.toml`, `poetry.toml`,
/// `pip.conf`, `pip.ini`, `go.env`; and the user-level files of Cargo, npm,
/// yarn, bun, pip, uv, Poetry and Go under `env.home`. Any such file naming
/// a registry, index or source, or present but unreadable, and any set
/// redirect variable in `env.vars`, makes that ecosystem private. Which
/// directory is active is the caller's business.
///
/// Every file is a regular file of at most [`crate::MAX_FILE_BYTES`], never
/// read through a symbolic link; at most [`MAX_PROJECT_TERMS`] names are
/// kept. Refuses `dir` when it is not a directory, is a symbolic link, is
/// the home directory or is a filesystem root. Does not run git.
pub fn project_terms_in(dir: &Path, env: &ProjectEnv) -> Result<Vec<Term>, String> {
    let meta = std::fs::symlink_metadata(dir).map_err(|e| format!("cannot read: {e}"))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err("not a directory (symbolic links are not followed)".into());
    }
    let real = dir
        .canonicalize()
        .map_err(|e| format!("cannot read: {e}"))?;
    if real.parent().is_none() {
        return Err("a filesystem root is not a project".into());
    }
    let home = env
        .home
        .as_ref()
        .map(|h| h.canonicalize().unwrap_or_else(|_| h.clone()));
    if home.as_deref() == Some(real.as_path()) {
        return Err("the home directory is not a project".into());
    }
    let mut scan = Scan::new();
    if let Some(n) = real.file_name() {
        scan.own([n.to_string_lossy().as_ref()]);
    }
    use Ecosystem::{Cargo, Go, Npm, Python, Swift};
    let parsers: [(&str, NameParser, Ecosystem); 6] = [
        ("Cargo.toml", cargo_names, Cargo),
        ("pyproject.toml", pyproject_names, Python),
        ("package.json", package_json_names, Npm),
        ("requirements.txt", requirements_names, Python),
        ("go.mod", go_mod_names, Go),
        ("Package.swift", package_swift_names, Swift),
    ];
    for (file, parse, eco) in parsers {
        match side_file(&real, &[file]) {
            Ok(Some(text)) => parse(&text, &mut scan),
            Ok(None) => {}
            Err(()) => scan.distrust(eco),
        }
    }

    // Registry redirects: project and ancestors, user level, environment.
    for level in config_levels(&real, home.as_deref()) {
        for (rel, eco, presence) in PROJECT_REDIRECT_FILES {
            check_redirect_file(&mut scan, &level, rel, eco, presence);
        }
    }
    if let Some(home) = &home {
        let var = |k: &str| env.vars.get(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        let cargo_home = var("CARGO_HOME").unwrap_or_else(|| home.join(".cargo"));
        let xdg = var("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
        let support = home.join("Library").join("Application Support");
        let user: [(&Path, &[&str], Ecosystem); 15] = [
            (&cargo_home, &["config.toml"], Cargo),
            (&cargo_home, &["config"], Cargo),
            (home, &[".npmrc"], Npm),
            (home, &[".yarnrc.yml"], Npm),
            (home, &[".yarnrc"], Npm),
            (home, &[".bunfig.toml"], Npm),
            (&xdg, &[".bunfig.toml"], Npm),
            (&xdg, &["pip", "pip.conf"], Python),
            (home, &[".pip", "pip.conf"], Python),
            (&support, &["pip", "pip.conf"], Python),
            (&xdg, &["uv", "uv.toml"], Python),
            (&xdg, &["pypoetry", "config.toml"], Python),
            (&support, &["pypoetry", "config.toml"], Python),
            (&xdg, &["go", "env"], Go),
            (&support, &["go", "env"], Go),
        ];
        for (base, rel, eco) in user {
            if std::fs::symlink_metadata(base).is_ok_and(|m| m.file_type().is_symlink()) {
                scan.distrust(eco);
            } else {
                check_redirect_file(&mut scan, base, rel, eco, false);
            }
        }
    }
    for (name, value) in &env.vars {
        if let Some(eco) = redirect_var(name).filter(|_| !value.is_empty()) {
            scan.distrust(eco);
        }
    }
    if let Ok(Some(text)) = side_file(&real, &[".git", "config"]) {
        git_remote_names(&text, &mut scan);
    }

    let mut private: HashSet<String> = HashSet::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut order: Vec<String> = Vec::new();
    let mut note = |name: String, public: bool| {
        if !good_name(&name) {
            return;
        }
        if seen.insert(name.clone()) {
            order.push(name.clone());
        }
        if !public {
            private.insert(name);
        }
    };
    for name in std::mem::take(&mut scan.own) {
        note(name, false);
    }
    for (eco, name, spec) in std::mem::take(&mut scan.deps) {
        let public = is_public_dependency(eco, &name, &spec, scan.clean(eco));
        note(name, public);
    }
    Ok(order
        .into_iter()
        .take(MAX_PROJECT_TERMS)
        .map(|n| {
            let source = if private.contains(&n) {
                TermSource::ProjectName
            } else {
                TermSource::Project
            };
            Term::new(&n, source)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dependency_is_public_only_on_positive_evidence() {
        use Ecosystem::*;
        #[rustfmt::skip]
        let cases: &[(Ecosystem, &str, &str, bool, bool)] = &[
            // Cargo
            (Cargo, "serde", r#""1.0""#, true, true),
            (Cargo, "serde", r#"{ version = "1", features = ["derive", "rc"] }"#, true, true),
            (Cargo, "serde", r#""1.0""#, false, false), // [registries] or source replacement
            (Cargo, "local", r#"{ path = "../local" }"#, true, false),
            (Cargo, "fork", r#"{ git = "https://example.com/fork" }"#, true, false),
            (Cargo, "inhouse", r#"{ version = "1", registry = "corp" }"#, true, false),
            (Cargo, "alias", r#"{ version = "1", package = "real" }"#, true, false),
            (Cargo, "nover", r#"{ features = ["x"] }"#, true, false),
            (Cargo, "unknown", "", true, false), // workspace entry not found
            // Poetry
            (Poetry, "pandas", r#""^2.1""#, true, true),
            (Poetry, "pandas", r#"{ version = "^2", extras = ["excel"] }"#, true, true),
            (Poetry, "mine", r#"{ path = "../mine", develop = true }"#, true, false),
            (Poetry, "corp", r#"{ version = "1", source = "corp" }"#, true, false),
            (Poetry, "pandas", r#""^2.1""#, false, false), // a Poetry source / uv index
            // npm
            (Npm, "next", "14", true, true),
            (Npm, "react", "^18.2.0 || ^19", true, true),
            (Npm, "@types/node", "20", true, false),
            (Npm, "mylib", "file:../mylib", true, false),
            (Npm, "otherlib", "workspace:*", true, false),
            (Npm, "fork", "github:someone/fork", true, false),
            (Npm, "fork", "someone/fork", true, false),
            (Npm, "alias", "npm:real@1", true, false),
            (Npm, "next", "14", false, false), // .npmrc registry, publishConfig, workspaces
            // Python (PEP 508)
            (Python, "requests", "requests>=2", true, true),
            (Python, "requests", "requests[socks] >=2,<3 ; python_version > '3.8'", true, true),
            (Python, "numpy", "numpy", true, true),
            (Python, "mypkg", "mypkg @ git+https://example.com/mypkg", true, false),
            (Python, "pinned", "pinned==1 --hash=sha256:00", true, false),
            (Python, "numpy", "numpy", false, false), // tool.uv index or sources, -i, ...
            // Go
            (Go, "text", "golang.org/x/text", true, true),
            (Go, "grpc", "google.golang.org/grpc", true, true),
            (Go, "yaml", "sigs.k8s.io/yaml", true, true),
            (Go, "cobra", "github.com/spf13/cobra", true, false),
            (Go, "tool", "git.internal.example/team/tool", true, false),
            (Go, "xx", "golang.org/xx/thing", true, false),
            (Go, "text", "golang.org/x/text", false, false), // go.env, unreadable go.mod
            // Swift
            (Swift, "swift-argument-parser", "https://github.com/apple/swift-argument-parser", true, false),
            (Swift, "corpkit", "https://git.internal.example/team/corpkit.git", true, false),
        ];
        for &(eco, name, spec, clean, want) in cases {
            assert_eq!(
                is_public_dependency(eco, name, spec, clean),
                want,
                "{eco:?} {name} {spec:?} clean={clean}"
            );
        }
    }
}
