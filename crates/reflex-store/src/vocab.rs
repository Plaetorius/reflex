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
use std::path::Path;

/// Generates the spoken forms of a term when it is first added. Owned by
/// the caller (the generator lives in `reflex-match`).
pub type SpokenForms<'a> = &'a dyn Fn(&str) -> Vec<String>;

/// One stored row of a canonical: its source, forms and last use.
type SourceRow = (TermSource, Vec<String>, Option<u64>);

/// Reads dependency names from a manifest's text.
type NameParser = fn(&str, &mut Vec<String>);

/// The most terms [`project_terms`] returns.
pub const MAX_PROJECT_TERMS: usize = 500;

/// The confidence of a hand-written alias. It is pinned: an undo never
/// lowers it.
pub const HAND_WRITTEN_CONFIDENCE: f32 = 1.0;

/// The order in which a canonical's sources decide the merged term's
/// source: the first wins. The stricter privacy reading comes first, so a
/// name that is both a person and an app is treated as a person.
const SOURCE_ORDER: [TermSource; 4] = [
    TermSource::User,
    TermSource::Entity,
    TermSource::InstalledApp,
    TermSource::Project,
];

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
    /// the first of user, entity, installed app, project that has it (the
    /// stricter privacy reading first); the spoken forms are the union, in
    /// that order; `last_used` is the latest; aliases belong to the
    /// canonical. Stale terms (gone from their source but kept for their
    /// learned aliases or use) are included.
    pub fn vocabulary(&self) -> Result<Vec<Term>, StoreError> {
        let conn = self.conn();
        let rows: Vec<(String, String, String, Option<i64>)> = {
            let mut stmt = conn
                .prepare("SELECT canonical, source, spoken_forms, last_used FROM terms")
                .map_err(engine)?;
            let rows = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .map_err(engine)?;
            rows.collect::<Result<_, _>>().map_err(engine)?
        };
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
        let rank = |s: TermSource| SOURCE_ORDER.iter().position(|o| *o == s).unwrap_or(9);
        let mut by: BTreeMap<String, Vec<SourceRow>> = BTreeMap::new();
        for (canonical, src, forms, last) in rows {
            by.entry(canonical).or_default().push((
                source_from(src)?,
                from_json(&forms)?,
                last.map(|v| v.max(0) as u64),
            ));
        }
        Ok(by
            .into_iter()
            .map(|(canonical, mut rows)| {
                rows.sort_by_key(|r| rank(r.0));
                let last_used = rows.iter().filter_map(|r| r.2).max();
                let source = rows[0].0;
                let spoken_forms = clean_forms(rows.into_iter().flat_map(|r| r.1));
                Term {
                    aliases: aliases.remove(&canonical).unwrap_or_default(),
                    canonical,
                    spoken_forms,
                    source,
                    last_used,
                }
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
    /// removed). Terms of other projects are kept. `Invalid` when a term is
    /// not of source project.
    pub fn set_project_terms(
        &self,
        dir: &Path,
        terms: &[Term],
        spoken: SpokenForms<'_>,
    ) -> Result<(), StoreError> {
        if let Some(t) = terms.iter().find(|t| t.source != TermSource::Project) {
            refuse_unstored(t.source)?;
            return Err(StoreError::Invalid(format!(
                "term {:?} is not a project term",
                t.canonical
            )));
        }
        let key = project_key(dir);
        let src = source_text(TermSource::Project)?;
        self.write(|c| {
            let wanted: HashSet<&str> = terms
                .iter()
                .map(|t| t.canonical.trim())
                .filter(|t| !t.is_empty())
                .collect();
            let mut changed = false;
            for name in &wanted {
                changed |= ensure_term(c, name, TermSource::Project, spoken)?;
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
            if changed {
                bump(c)?;
            }
            Ok(())
        })
    }

    /// Stored terms (one per `(canonical, source)` row) that have not had
    /// extra spoken forms added yet, optionally of one source only, for a
    /// background job. Each comes with its own source, so the job can check
    /// [`TermSource::may_leave_the_machine_for_spoken_forms`] per term.
    pub fn terms_without_extra_forms(
        &self,
        source: Option<TermSource>,
    ) -> Result<Vec<Term>, StoreError> {
        let src = source.map(source_text).transpose()?;
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT canonical, source, spoken_forms FROM terms
                 WHERE extra_forms = 0 AND (?1 IS NULL OR source = ?1)
                 ORDER BY canonical, source",
            )
            .map_err(engine)?;
        let rows = stmt
            .query_map([src], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(engine)?;
        rows.map(|row| {
            let (canonical, src, forms) = row.map_err(engine)?;
            let mut t = Term::new(&canonical, source_from(src)?);
            t.spoken_forms = from_json(&forms)?;
            Ok(t)
        })
        .collect()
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

/// The leading package name of a requirement, for example `requests` in
/// `requests>=2.0 ; python_version > "3"`.
fn requirement_name(text: &str) -> &str {
    let text = text.trim();
    let end = text
        .find(|ch: char| !(ch.is_alphanumeric() || "._-".contains(ch)))
        .unwrap_or(text.len());
    &text[..end]
}

/// Quoted strings on a line.
fn quoted(line: &str) -> Vec<&str> {
    line.split('"').skip(1).step_by(2).collect()
}

/// Keys of dependency tables in a TOML manifest, read line by line: a
/// table whose name ends in `dependencies` (`[dependencies]`,
/// `[workspace.dependencies]`, `[tool.poetry.group.dev.dependencies]`,
/// ...) gives its keys, and `[dependencies.name]` gives `name`. Also the
/// requirement strings of a `dependencies = [...]` array (pyproject).
fn toml_deps(text: &str, out: &mut Vec<String>) {
    let mut in_deps = false;
    let mut in_array = false;
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if in_array {
            out.extend(
                quoted(line)
                    .into_iter()
                    .map(|q| requirement_name(q).to_owned()),
            );
            if line.contains(']') {
                in_array = false;
            }
            continue;
        }
        if let Some(header) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            let header = header.trim_matches(['[', ']']).trim();
            in_deps = header.ends_with("dependencies");
            if let Some((_, name)) = header.rsplit_once("dependencies.") {
                out.push(name.trim_matches('"').to_owned());
            }
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key == "dependencies" || (in_deps && value.trim_start().starts_with('[')) {
            if value.trim_start().starts_with('[') {
                out.extend(
                    quoted(value)
                        .into_iter()
                        .map(|q| requirement_name(q).to_owned()),
                );
                in_array = !value.contains(']');
            }
            continue;
        }
        if in_deps {
            let name = key.split('.').next().unwrap_or(key).trim_matches('"');
            if name != "python" {
                out.push(name.to_owned());
            }
        }
    }
}

fn package_json_deps(text: &str, out: &mut Vec<String>) {
    let Ok(serde_json::Value::Object(root)) = serde_json::from_str::<serde_json::Value>(text)
    else {
        return;
    };
    for table in [
        "dependencies",
        "devDependencies",
        "peerDependencies",
        "optionalDependencies",
    ] {
        if let Some(serde_json::Value::Object(deps)) = root.get(table) {
            out.extend(deps.keys().cloned());
        }
    }
}

fn requirements_deps(text: &str, out: &mut Vec<String>) {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('-') {
            continue;
        }
        out.push(requirement_name(line).to_owned());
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

fn go_mod_deps(text: &str, out: &mut Vec<String>) {
    let mut block = false;
    for line in text.lines() {
        let line = line.split("//").next().unwrap_or("").trim();
        if block {
            if line.starts_with(')') {
                block = false;
            } else if let Some(m) = line.split_whitespace().next() {
                out.extend(last_segment(m));
            }
        } else if let Some(rest) = line.strip_prefix("require") {
            let rest = rest.trim();
            if rest.starts_with('(') {
                block = true;
            } else if let Some(m) = rest.split_whitespace().next() {
                out.extend(last_segment(m));
            }
        }
    }
}

fn package_swift_deps(text: &str, out: &mut Vec<String>) {
    for line in text.lines().filter(|l| l.contains(".package(")) {
        if let Some(i) = line.find("name:") {
            if let Some(name) = quoted(&line[i..]).first() {
                out.push((*name).to_owned());
                continue;
            }
        }
        if let Some(i) = line.find("url:") {
            if let Some(url) = quoted(&line[i..]).first() {
                out.extend(last_segment(url));
            }
        }
    }
}

/// The repository name of every remote url in a git config.
fn git_remote_names(text: &str, out: &mut Vec<String>) {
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
                    out.extend(last_segment(v));
                }
            }
        }
    }
}

/// The terms of a project directory (source project): the names of its
/// dependencies in `Cargo.toml`, `package.json`, `pyproject.toml`,
/// `requirements.txt`, `go.mod` and `Package.swift` (those present at the
/// top of `dir`), the directory's name, and the repository name of each
/// remote in `.git/config`. Which directory is active is the caller's
/// business.
///
/// Reads only those files, directly inside `dir`, each a regular file of at
/// most [`crate::MAX_FILE_BYTES`] and never through a symbolic link; keeps
/// only names, at most [`MAX_PROJECT_TERMS`]. Refuses `dir` when it is not a
/// directory, is a symbolic link, is the home directory or is a filesystem
/// root. Does not run git.
pub fn project_terms(dir: &Path) -> Result<Vec<Term>, String> {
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
    if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        if Path::new(&home).canonicalize().is_ok_and(|h| h == real) {
            return Err("the home directory is not a project".into());
        }
    }
    let mut names: Vec<String> = Vec::new();
    names.extend(real.file_name().map(|n| n.to_string_lossy().into_owned()));
    let parsers: [(&str, NameParser); 6] = [
        ("Cargo.toml", toml_deps),
        ("pyproject.toml", toml_deps),
        ("package.json", package_json_deps),
        ("requirements.txt", requirements_deps),
        ("go.mod", go_mod_deps),
        ("Package.swift", package_swift_deps),
    ];
    for (file, parse) in parsers {
        let path = real.join(file);
        if path.exists() || std::fs::symlink_metadata(&path).is_ok() {
            if let Ok(text) = read_limited(&path) {
                parse(&text, &mut names);
            }
        }
    }
    let git = real.join(".git");
    if std::fs::symlink_metadata(&git).is_ok_and(|m| m.is_dir()) {
        if let Ok(text) = read_limited(&git.join("config")) {
            git_remote_names(&text, &mut names);
        }
    }
    let mut seen = HashSet::new();
    Ok(names
        .into_iter()
        .map(|n| n.trim().to_owned())
        .filter(|n| good_name(n) && seen.insert(n.clone()))
        .take(MAX_PROJECT_TERMS)
        .map(|n| Term::new(&n, TermSource::Project))
        .collect())
}
