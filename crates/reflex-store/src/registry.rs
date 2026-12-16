//! The offline parts of the route registry (plan v2, section 14).
//!
//! - **Re-verification on app update.** [`SqliteStore::note_app_version`]
//!   records the version an app reports (an opaque string: the caller must
//!   use the same notion of version as for its menu scans). A routine whose
//!   evidence is from another version is read as `shadow`, never active,
//!   until it is re-verified: a menu routine whose scan was made on another
//!   version, and any routine whose last live verification failed, ran on
//!   another version, or cannot be tied to the current version (one of the
//!   two versions unknown: fail closed). A pass with neither version known
//!   (a routine with no app) counts. A menu scan is compared only when the
//!   app's current version was noted: the app does not note versions yet,
//!   and failing closed there would turn every menu routine off. Nothing is rewritten: the status is
//!   lowered at read ([`SqliteStore::unverified_routines`] says which and
//!   why), so a new scan or a passing live verification lifts it.
//! - **Verifier.** [`verify_route`] runs one route of a routine in a
//!   [`VerifyWorld`] and checks the routine's goal there, giving a
//!   [`Verification`] (time, app version, result) that
//!   [`SqliteStore::verify_route`] stores next to the route. A fake world
//!   (the fixture app, a scripted tree) runs freely; a live world is
//!   refused unless [`VerifierSwitch::live`] is set, which needs the
//!   human's go-ahead. A fake pass proves nothing about the real app and
//!   lifts no version gate.
//! - **Mining.** [`mine_url_schemes`] (an app's declared URL schemes) and
//!   [`mine_landmarks`] (toolbar buttons with a developer identifier in a
//!   tree handed in) make candidate routines: source `community`, status
//!   `shadow`, stored apart by [`SqliteStore::add_mined_routines`]. They
//!   are never loaded with the routines the matcher sees, never add a URL
//!   scheme to the allowlist (D25), and hold selectors and goals, never
//!   coordinates.

use crate::menus::{now_ms, title_trigger, unsafe_word, words, MENU_RISK};
use crate::sqlite::{engine, SqliteStore};
use crate::startup::InstalledApp;
use reflex_types::{
    AppId, AxNode, AxTree, Predicate, Route, Routine, RoutineId, Selector, SlotValues, Source,
    Status, Step, StepAction, Store, StoreError, Thresholds, ValidFor,
};
use rusqlite::{params, OptionalExtension};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::time::Instant;

/// The declared risk of every mined command step: what a mined control
/// does is not known, so the gate asks every time.
pub const MINED_RISK: &str = "mined";

/// URL schemes no app owns alone: never mined as an app's own link.
pub const SHARED_SCHEMES: &[&str] = &[
    "http",
    "https",
    "file",
    "ftp",
    "mailto",
    "tel",
    "sms",
    "data",
    "javascript",
    "about",
    "blob",
    "ws",
    "wss",
];

/// The longest label a mined toolbar button may have, in words and in
/// characters: a longer one may be user content (a document name).
pub const MAX_LANDMARK_WORDS: usize = 4;
/// See [`MAX_LANDMARK_WORDS`].
pub const MAX_LANDMARK_CHARS: usize = 40;

/// Step timeout of the step that brings the app forward.
const FRONT_TIMEOUT_MS: u64 = 15_000;

// ---------------------------------------------------------------- versions

/// Why a routine is read as `shadow` ([`SqliteStore::unverified_routines`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unverified {
    /// A menu routine whose scan was made on another version of its app.
    MenuScan {
        /// The version the scan was made on.
        scanned: String,
        /// The version the app reports now.
        current: String,
    },
    /// The last live verification of one of its routes ran on another
    /// version of the app.
    OtherVersion {
        /// The route.
        route_key: String,
        /// The version it was verified on.
        verified: String,
        /// The version the app reports now.
        current: String,
    },
    /// The last live verification of one of its routes failed. Gates
    /// whatever versions are known.
    Failed {
        /// The route.
        route_key: String,
    },
    /// The last live verification of one of its routes passed, but one of
    /// the two versions is unknown: the record has no version while the
    /// app's current one is known, or the record has one while no current
    /// version was noted. Fail closed.
    VersionUnknown {
        /// The route.
        route_key: String,
        /// The version recorded with the verification, if any.
        verified: Option<String>,
        /// The version the app reports now, if noted.
        current: Option<String>,
    },
}

/// What [`SqliteStore::note_app_version`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionChange {
    /// The bundle id, lowercased.
    pub bundle_id: String,
    /// The version noted before, if any.
    pub previous: Option<String>,
    /// The version noted now.
    pub current: String,
    /// The routines of this app that are now read as `shadow`, and why.
    pub unverified: Vec<(RoutineId, Unverified)>,
}

impl VersionChange {
    /// True when a version was known before and differs.
    pub fn changed(&self) -> bool {
        self.previous.as_deref().is_some_and(|p| p != self.current)
    }
}

fn key_of(bundle_id: &str) -> String {
    bundle_id.trim().to_lowercase()
}

fn i64_ms(ms: u64) -> i64 {
    i64::try_from(ms).unwrap_or(i64::MAX)
}

impl SqliteStore {
    /// Records the version `bundle_id` reports now. A version that differs
    /// from the one its menu scan or its live verifications were made on
    /// makes those routines read as `shadow` until re-verified (see the
    /// module documentation). The version is opaque: use the same notion
    /// as for [`SqliteStore::add_menu_scan`].
    pub fn note_app_version(
        &self,
        bundle_id: &str,
        version: &str,
    ) -> Result<VersionChange, StoreError> {
        let key = key_of(bundle_id);
        let version = version.trim();
        if key.is_empty() || version.is_empty() {
            return Err(StoreError::Invalid("empty bundle id or version".into()));
        }
        let previous = self.app_version(&key)?;
        self.write(|c| {
            c.execute(
                "INSERT INTO app_versions (bundle_id, version, seen_ms) VALUES (?1, ?2, ?3)
                 ON CONFLICT (bundle_id) DO UPDATE SET version = ?2, seen_ms = ?3",
                params![key, version, i64_ms(now_ms())],
            )
            .map_err(engine)?;
            Ok(())
        })?;
        let unverified = self
            .unverified_routines()?
            .into_iter()
            .filter(|(id, _)| {
                id.as_str().starts_with(&format!("menu.{key}."))
                    || self.verified_bundle(id).is_some_and(|b| b == key)
            })
            .collect();
        Ok(VersionChange {
            bundle_id: key,
            previous,
            current: version.to_owned(),
            unverified,
        })
    }

    /// The version last noted for `bundle_id`.
    pub fn app_version(&self, bundle_id: &str) -> Result<Option<String>, StoreError> {
        self.conn()
            .query_row(
                "SELECT version FROM app_versions WHERE bundle_id = ?1",
                [key_of(bundle_id)],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(engine)
    }

    fn verified_bundle(&self, id: &RoutineId) -> Option<String> {
        self.conn()
            .query_row(
                "SELECT bundle_id FROM route_verifications
                 WHERE routine_id = ?1 AND world = 'live' AND bundle_id IS NOT NULL",
                [id.as_str()],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .ok()
            .flatten()
    }

    /// Every routine read as `shadow` because its evidence is from another
    /// version of its app, or failed, with the reason (one per routine).
    pub fn unverified_routines(&self) -> Result<Vec<(RoutineId, Unverified)>, StoreError> {
        let mut all = self.collect_routines(None, false)?;
        let reasons = self.gate_reasons(&all)?;
        all.retain(|r| reasons.contains_key(&r.id));
        Ok(all
            .into_iter()
            .filter_map(|r| reasons.get(&r.id).cloned().map(|why| (r.id, why)))
            .collect())
    }

    /// Why each of `routines` is unverified, by id.
    fn gate_reasons(
        &self,
        routines: &[Routine],
    ) -> Result<HashMap<RoutineId, Unverified>, StoreError> {
        let c = self.conn();
        let versions: HashMap<String, String> =
            pairs(&c, "SELECT bundle_id, version FROM app_versions")?;
        let scans: HashMap<String, String> =
            pairs(&c, "SELECT bundle_id, version FROM menu_scans")?;
        let mut st = c
            .prepare(
                "SELECT routine_id, route_key, bundle_id, app_version, result
                 FROM route_verifications WHERE world = 'live' ORDER BY routine_id, route_key",
            )
            .map_err(engine)?;
        let rows = st
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })
            .map_err(engine)?;
        let mut live: HashMap<String, Vec<LiveRecord>> = HashMap::new();
        for row in rows {
            let (id, route, bundle, version, result) = row.map_err(engine)?;
            live.entry(id)
                .or_default()
                .push((route, bundle, version, result));
        }
        let mut out = HashMap::new();
        for r in routines {
            let menu_key = r
                .valid_for
                .as_ref()
                .map(|v| key_of(v.app.as_str()))
                .filter(|k| r.id.as_str().starts_with(&format!("menu.{k}.")));
            if let Some(k) = menu_key {
                if let (Some(scanned), Some(current)) = (scans.get(&k), versions.get(&k)) {
                    if scanned != current {
                        out.insert(
                            r.id.clone(),
                            Unverified::MenuScan {
                                scanned: scanned.clone(),
                                current: current.clone(),
                            },
                        );
                        continue;
                    }
                }
            }
            for (route_key, bundle, version, result) in
                live.get(r.id.as_str()).into_iter().flatten()
            {
                let current = bundle.as_ref().and_then(|b| versions.get(b));
                let route_key = route_key.clone();
                // Fail closed: a failure always gates; a pass counts only
                // on the version the app reports now.
                let why = if result != "pass" {
                    Some(Unverified::Failed { route_key })
                } else {
                    match (version, current) {
                        (Some(v), Some(cur)) if v != cur => Some(Unverified::OtherVersion {
                            route_key,
                            verified: v.clone(),
                            current: cur.clone(),
                        }),
                        (Some(_), Some(_)) | (None, None) => None,
                        (verified, current) => Some(Unverified::VersionUnknown {
                            route_key,
                            verified: verified.clone(),
                            current: current.cloned(),
                        }),
                    }
                };
                if let Some(why) = why {
                    out.insert(r.id.clone(), why);
                    break;
                }
            }
        }
        Ok(out)
    }

    /// Lowers every unverified active routine of `routines` to `shadow`.
    pub(crate) fn apply_version_gate(&self, routines: &mut [Routine]) -> Result<(), StoreError> {
        let reasons = self.gate_reasons(routines)?;
        for r in routines.iter_mut() {
            if r.status == Status::Active && reasons.contains_key(&r.id) {
                r.status = Status::Shadow;
            }
        }
        Ok(())
    }
}

/// A live verification: route key, bundle id, app version, result.
type LiveRecord = (String, Option<String>, Option<String>, String);

fn pairs(c: &rusqlite::Connection, sql: &str) -> Result<HashMap<String, String>, StoreError> {
    let mut st = c.prepare(sql).map_err(engine)?;
    let rows = st
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(engine)?;
    rows.collect::<Result<_, _>>().map_err(engine)
}

// ---------------------------------------------------------------- verifier

/// The kind of world a verification runs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorldKind {
    /// A dry or fake world: the fixture app, a scripted tree. Its result
    /// proves nothing about the real app.
    Fake,
    /// A real install of the app. Only with [`VerifierSwitch::live`].
    Live,
}

impl WorldKind {
    fn text(self) -> &'static str {
        match self {
            WorldKind::Fake => "fake",
            WorldKind::Live => "live",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "fake" => Some(WorldKind::Fake),
            "live" => Some(WorldKind::Live),
            _ => None,
        }
    }
}

/// Where a route is run to verify it. The store cannot run steps or read
/// an accessibility tree; the world does both. An adapter over the
/// executor and the fixture world belongs in `reflex-act`.
pub trait VerifyWorld {
    /// Fake or live.
    fn kind(&self) -> WorldKind;
    /// The version of the app installed in this world, in the same notion
    /// as [`SqliteStore::note_app_version`].
    fn app_version(&self, bundle_id: &str) -> Option<String>;
    /// Runs route `index` of `routine` with `slots`. `Err`: why the route
    /// could not run.
    fn run_route(&self, routine: &Routine, index: usize, slots: &SlotValues) -> Result<(), String>;
    /// Whether `predicate` holds now, `app` the routine's app. `None`:
    /// cannot tell.
    fn holds(&self, predicate: &Predicate, app: Option<&AppId>) -> Option<bool>;
}

/// Whether live verification is allowed. Off by default: a live run fires
/// routes on the user's real apps and needs the human's go-ahead.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VerifierSwitch {
    /// Allows a [`WorldKind::Live`] world.
    pub live: bool,
}

/// The outcome of one verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyResult {
    /// The route ran and the goal holds.
    Pass,
    /// The route did not run, or the goal does not hold.
    Fail(String),
    /// Nothing could be checked: no goal, or the world cannot tell.
    Unchecked(String),
}

impl VerifyResult {
    fn parts(&self) -> (&'static str, Option<&str>) {
        match self {
            VerifyResult::Pass => ("pass", None),
            VerifyResult::Fail(d) => ("fail", Some(d)),
            VerifyResult::Unchecked(d) => ("unchecked", Some(d)),
        }
    }
}

/// One verification of one route, stored next to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verification {
    /// The routine.
    pub routine: RoutineId,
    /// The route ([`Routine::route_key`]).
    pub route_key: String,
    /// The world it ran in.
    pub world: WorldKind,
    /// The app's bundle id, lowercased, when the routine names an app.
    pub bundle_id: Option<String>,
    /// The version of the app in that world, when known.
    pub app_version: Option<String>,
    /// The result.
    pub result: VerifyResult,
    /// When, Unix milliseconds.
    pub verified_ms: u64,
    /// Time from the first step to the goal check, for a pass.
    pub done_ms: Option<u64>,
}

/// Why a verification was not made.
#[derive(Debug)]
pub enum VerifyError {
    /// A live world without [`VerifierSwitch::live`].
    LiveNotAllowed,
    /// A live world and a step with a declared risk other than "ask on
    /// first use" ([`MENU_RISK`], [`MINED_RISK`]): never fired unattended.
    LiveRisk(String),
    /// No such routine.
    NoRoutine(RoutineId),
    /// No route at this index.
    NoRoute(usize),
    /// The store failed.
    Store(StoreError),
}

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VerifyError::LiveNotAllowed => {
                f.write_str("live verification is switched off (needs the human's go-ahead)")
            }
            VerifyError::LiveRisk(r) => write!(f, "a step declares risk {r:?}: never run live"),
            VerifyError::NoRoutine(id) => write!(f, "no routine {id}"),
            VerifyError::NoRoute(i) => write!(f, "no route {i}"),
            VerifyError::Store(e) => write!(f, "store: {e}"),
        }
    }
}

impl std::error::Error for VerifyError {}

impl From<StoreError> for VerifyError {
    fn from(e: StoreError) -> Self {
        VerifyError::Store(e)
    }
}

/// Runs route `index` of `routine` in `world` and checks the routine's
/// goal (else the route's last step's postcondition), rendered with
/// `slots`. `bundle_id` is the app whose version is recorded.
///
/// A live world is refused, before anything runs, unless `switch.live`,
/// and always for a route with a step whose declared risk is not one that
/// only asks on first use. With no goal to check, nothing runs.
pub fn verify_route(
    world: &dyn VerifyWorld,
    routine: &Routine,
    index: usize,
    slots: &SlotValues,
    switch: VerifierSwitch,
    bundle_id: Option<&str>,
) -> Result<Verification, VerifyError> {
    let route = routine
        .routes
        .get(index)
        .ok_or(VerifyError::NoRoute(index))?;
    let route_key = routine
        .route_key(index)
        .ok_or(VerifyError::NoRoute(index))?;
    let kind = world.kind();
    if kind == WorldKind::Live {
        if !switch.live {
            return Err(VerifyError::LiveNotAllowed);
        }
        if let Some(risk) = route.steps().into_iter().find_map(|s| {
            s.risk
                .filter(|r| r.as_str() != MENU_RISK && r.as_str() != MINED_RISK)
        }) {
            return Err(VerifyError::LiveRisk(risk));
        }
    }
    let bundle_id = bundle_id.map(key_of);
    let app_version = bundle_id.as_deref().and_then(|b| world.app_version(b));
    let record = |result: VerifyResult, done_ms: Option<u64>| Verification {
        routine: routine.id.clone(),
        route_key: route_key.clone(),
        world: kind,
        bundle_id: bundle_id.clone(),
        app_version: app_version.clone(),
        result,
        verified_ms: now_ms(),
        done_ms,
    };
    let goal = routine
        .goal
        .clone()
        .or_else(|| route.steps().last().and_then(|s| s.expect.clone()));
    let Some(goal) = goal else {
        return Ok(record(VerifyResult::Unchecked("no goal".into()), None));
    };
    let predicate = match goal.parse::<Predicate>().map(|p| p.render(slots)) {
        Ok(Ok(p)) => p,
        Ok(Err(e)) => return Ok(record(VerifyResult::Unchecked(format!("goal: {e}")), None)),
        Err(e) => return Ok(record(VerifyResult::Unchecked(format!("goal: {e}")), None)),
    };
    let start = Instant::now();
    if let Err(why) = world.run_route(routine, index, slots) {
        return Ok(record(VerifyResult::Fail(why), None));
    }
    let app = routine.valid_for.as_ref().map(|v| v.app.clone());
    Ok(match world.holds(&predicate, app.as_ref()) {
        Some(true) => {
            let ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
            record(VerifyResult::Pass, Some(ms))
        }
        Some(false) => record(
            VerifyResult::Fail(format!("goal does not hold: {goal}")),
            None,
        ),
        None => record(
            VerifyResult::Unchecked("the world cannot tell".into()),
            None,
        ),
    })
}

impl SqliteStore {
    /// Verifies route `index` of routine `id` (a loaded or a mined one) in
    /// `world` with [`verify_route`], and stores the record next to the
    /// route, replacing the last one of the same world. The app is the
    /// routine's `valid_for` app, its bundle id taken from its app map
    /// when it has one.
    ///
    /// This is the live verifier's entry point too: with a live world it
    /// does nothing unless `switch.live` is set, which needs the human's
    /// go-ahead.
    pub fn verify_route(
        &self,
        world: &dyn VerifyWorld,
        id: &RoutineId,
        index: usize,
        slots: &SlotValues,
        switch: VerifierSwitch,
    ) -> Result<Verification, VerifyError> {
        let routine = self
            .collect_routines(None, false)?
            .into_iter()
            .chain(self.mined_routines(None)?)
            .find(|r| &r.id == id)
            .ok_or_else(|| VerifyError::NoRoutine(id.clone()))?;
        let bundle = match &routine.valid_for {
            Some(v) => Some(
                self.app_map(&v.app)?
                    .map_or_else(|| v.app.as_str().to_owned(), |m| m.bundle_id),
            ),
            None => None,
        };
        let v = verify_route(world, &routine, index, slots, switch, bundle.as_deref())?;
        self.record_verification(&v)?;
        Ok(v)
    }

    /// Stores a verification, replacing the last one of the same routine,
    /// route and world.
    pub fn record_verification(&self, v: &Verification) -> Result<(), StoreError> {
        let (result, detail) = v.result.parts();
        self.write(|c| {
            c.execute(
                "INSERT OR REPLACE INTO route_verifications
                 (routine_id, route_key, world, bundle_id, app_version, result, detail,
                  verified_ms, done_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    v.routine.as_str(),
                    v.route_key,
                    v.world.text(),
                    v.bundle_id,
                    v.app_version,
                    result,
                    detail,
                    i64_ms(v.verified_ms),
                    v.done_ms.map(i64_ms),
                ],
            )
            .map_err(engine)?;
            Ok(())
        })
    }

    /// The stored verifications of a routine, by route and world.
    pub fn verifications(&self, id: &RoutineId) -> Result<Vec<Verification>, StoreError> {
        let c = self.conn();
        let mut st = c
            .prepare(
                "SELECT route_key, world, bundle_id, app_version, result, detail, verified_ms,
                        done_ms
                 FROM route_verifications WHERE routine_id = ?1 ORDER BY route_key, world",
            )
            .map_err(engine)?;
        let rows = st
            .query_map([id.as_str()], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, i64>(6)?,
                    r.get::<_, Option<i64>>(7)?,
                ))
            })
            .map_err(engine)?;
        let mut out = Vec::new();
        for row in rows {
            let (route_key, world, bundle_id, app_version, result, detail, at, done) =
                row.map_err(engine)?;
            let Some(world) = WorldKind::parse(&world) else {
                continue;
            };
            let detail = detail.unwrap_or_default();
            let result = match result.as_str() {
                "pass" => VerifyResult::Pass,
                "fail" => VerifyResult::Fail(detail),
                _ => VerifyResult::Unchecked(detail),
            };
            out.push(Verification {
                routine: id.clone(),
                route_key,
                world,
                bundle_id,
                app_version,
                result,
                verified_ms: u64::try_from(at).unwrap_or(0),
                done_ms: done.and_then(|d| u64::try_from(d).ok()),
            });
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------- mining

/// Where a mined routine came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MinedKind {
    /// A URL scheme the app declares in its `Info.plist`.
    UrlScheme,
    /// A toolbar button with a developer identifier.
    Landmark,
}

impl MinedKind {
    /// The id segment and stored kind.
    pub fn segment(self) -> &'static str {
        match self {
            MinedKind::UrlScheme => "scheme",
            MinedKind::Landmark => "landmark",
        }
    }
}

/// What one mining pass made, and what it left out and why.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Mined {
    /// The candidate routines: `community`, `shadow`, `valid_for` the app.
    pub routines: Vec<Routine>,
    /// What was left out (a scheme, or a button's identifier) and why.
    pub skipped: Vec<(String, String)>,
}

fn bundle_key(app: &InstalledApp) -> Option<String> {
    let key = key_of(&app.bundle_id);
    (!key.is_empty() && !key.contains(char::is_whitespace) && !key.contains(['{', '}']))
        .then_some(key)
}

fn front(bundle: &str) -> String {
    format!("frontmost({bundle:?})")
}

fn candidate(
    id: String,
    triggers: Vec<String>,
    bundle: &str,
    verb: Option<&str>,
    routes: Vec<Route>,
) -> Routine {
    Routine {
        id: RoutineId::from(id),
        triggers,
        negatives: Vec::new(),
        opposites: Vec::new(),
        slots: BTreeMap::new(),
        goal: Some(front(bundle)),
        verb: verb.map(str::to_owned),
        reversible: false,
        routes,
        stats: Default::default(),
        valid_for: Some(ValidFor {
            app: AppId::from(bundle.to_owned()),
            versions: None,
        }),
        source: Source::Community,
        status: Status::Shadow,
        thresholds: Thresholds::default(),
        promotion: Default::default(),
    }
}

fn plain_scheme(s: &str) -> bool {
    let mut chars = s.chars();
    s.len() <= 64
        && chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "+.-".contains(c))
}

/// One candidate per URL scheme the app declares: open `<scheme>://`,
/// goal the app frontmost. A scheme root only brings the app forward, so
/// it never does more than the app's open routine, and the scheme is never
/// added to the allowlist of schemes Reflex may open (D25). Left out: a
/// scheme several apps share ([`SHARED_SCHEMES`]) and a malformed one.
pub fn mine_url_schemes(app: &InstalledApp, schemes: &[String]) -> Mined {
    let mut out = Mined::default();
    let Some(key) = bundle_key(app) else {
        return out;
    };
    let name = words(&app.name).join(" ");
    let mut seen = HashSet::new();
    for scheme in schemes {
        let s = scheme.trim().to_lowercase();
        if !plain_scheme(&s) {
            out.skipped.push((s, "not a plain scheme name".into()));
        } else if SHARED_SCHEMES.contains(&s.as_str()) {
            out.skipped.push((s, "shared by many apps".into()));
        } else if seen.insert(s.clone()) {
            let slug: String = s
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect();
            let trigger = if name.is_empty() {
                format!("open the {slug} link")
            } else {
                format!("open {name} by its link")
            };
            out.routines.push(candidate(
                format!("mined.{key}.scheme.{slug}"),
                vec![trigger],
                &app.bundle_id,
                Some("open"),
                vec![Route::Link {
                    open: format!("{s}://"),
                    expect: Some(front(&app.bundle_id)),
                    then: Vec::new(),
                }],
            ));
        }
    }
    out
}

fn role_is(node: &AxNode, role: &str) -> bool {
    node.role
        .strip_prefix("AX")
        .unwrap_or(&node.role)
        .eq_ignore_ascii_case(role)
}

fn plain_identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 80
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-:".contains(c))
}

/// One candidate per toolbar button of `tree` (the app's own tree, handed
/// in) that has a developer identifier: press it by role and identifier,
/// after bringing the app forward with the button present. The trigger is
/// the button's label. The press step declares [`MINED_RISK`], so the gate
/// asks every time. Left out: a button whose identifier is not plain or
/// not unique in the tree, whose label is missing, long (may be content)
/// or holds an unsafe word (the menu filter), and every button of a tree
/// of another app. Only role and identifier are stored: no position.
pub fn mine_landmarks(app: &InstalledApp, tree: &AxTree) -> Mined {
    let mut out = Mined::default();
    let Some(key) = bundle_key(app) else {
        return out;
    };
    if key_of(tree.app.as_str()) != key {
        out.skipped
            .push((tree.app.to_string(), "the tree is of another app".into()));
        return out;
    }
    let mut buttons: Vec<&AxNode> = Vec::new();
    collect_toolbar_buttons(&tree.root, false, &mut buttons);
    let mut counts: HashMap<&str, usize> = HashMap::new();
    tree.root.walk(&mut |n| {
        if let Some(i) = n.identifier.as_deref() {
            *counts.entry(i).or_default() += 1;
        }
    });
    let mut seen = HashSet::new();
    for b in buttons {
        let Some(ident) = b
            .identifier
            .as_deref()
            .map(str::trim)
            .filter(|i| !i.is_empty())
        else {
            continue;
        };
        let skip = |why: &str| (ident.to_owned(), why.to_owned());
        if !plain_identifier(ident) {
            out.skipped.push(skip("identifier not plain"));
            continue;
        }
        if counts.get(ident).copied().unwrap_or(0) != 1 || !seen.insert(ident.to_owned()) {
            out.skipped.push(skip("identifier not unique"));
            continue;
        }
        if b.secure {
            out.skipped.push(skip("secure"));
            continue;
        }
        let label = b
            .title
            .as_deref()
            .or(b.description.as_deref())
            .map(str::trim)
            .unwrap_or_default();
        let trigger = title_trigger(label);
        if trigger.is_empty() {
            out.skipped.push(skip("no label"));
            continue;
        }
        if label.chars().count() > MAX_LANDMARK_CHARS
            || trigger.split_whitespace().count() > MAX_LANDMARK_WORDS
        {
            out.skipped.push(skip("label too long, may be content"));
            continue;
        }
        if let Some((category, word)) = unsafe_word(&[label.to_owned()]) {
            out.skipped
                .push(skip(&format!("unsafe ({category}: {word})")));
            continue;
        }
        let slug: String = ident
            .to_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let selector = Selector {
            role: Some("Button".into()),
            identifier: Some(ident.to_owned()),
            ..Default::default()
        };
        let f = front(&app.bundle_id);
        let mut launch = Step::new(StepAction::Launch(app.bundle_id.trim().to_owned()))
            .expecting(&format!("{f} && exists({selector})"));
        launch.timeout_ms = Some(FRONT_TIMEOUT_MS);
        let press = Step::new(StepAction::AxPress(selector))
            .always()
            .with_risk(MINED_RISK)
            .expecting(&f);
        out.routines.push(candidate(
            format!("mined.{key}.landmark.{slug}"),
            vec![trigger.clone(), format!("click {trigger}")],
            app.bundle_id.trim(),
            None,
            vec![Route::Ui {
                steps: vec![launch, press],
            }],
        ));
    }
    out
}

fn collect_toolbar_buttons<'a>(node: &'a AxNode, in_toolbar: bool, out: &mut Vec<&'a AxNode>) {
    let in_toolbar = in_toolbar || role_is(node, "Toolbar");
    if in_toolbar && role_is(node, "Button") {
        out.push(node);
    }
    for c in &node.children {
        collect_toolbar_buttons(c, in_toolbar, out);
    }
}

/// True for a mined routine as [`mine_url_schemes`] or [`mine_landmarks`]
/// make them, for bundle `key` and `kind`: anything else is never stored.
fn well_formed_mined(r: &Routine, key: &str, kind: MinedKind) -> bool {
    let prefix = format!("mined.{key}.{}.", kind.segment());
    let shape = r.id.as_str().starts_with(&prefix)
        && r.source == Source::Community
        && r.status == Status::Shadow
        && !r.reversible
        && r.slots.is_empty()
        && !r.triggers.is_empty()
        && r.goal.is_some()
        && r.valid_for
            .as_ref()
            .is_some_and(|v| key_of(v.app.as_str()) == key)
        && r.validate().iter().all(|i| !i.fatal)
        && r.routes.len() == 1;
    shape
        && match (kind, &r.routes[0]) {
            (MinedKind::UrlScheme, Route::Link { open, then, .. }) => {
                then.is_empty()
                    && open
                        .strip_suffix("://")
                        .is_some_and(|s| plain_scheme(s) && !SHARED_SCHEMES.contains(&s))
            }
            (MinedKind::Landmark, Route::Ui { steps }) => {
                matches!(steps.as_slice(), [launch, press]
                    if matches!(&launch.action, StepAction::Launch(b) if key_of(b) == key)
                        && launch.risk.is_none()
                        && matches!(&press.action, StepAction::AxPress(sel)
                            if sel.identifier.is_some()
                                && sel.title.is_none()
                                && sel.title_contains.is_none())
                        && press.always
                        && press.risk.as_deref() == Some(MINED_RISK))
            }
            _ => false,
        }
}

impl SqliteStore {
    /// Stores the mined routines of one app and kind, replacing that app's
    /// earlier ones of the kind, with the app version they were mined on.
    /// A routine that is not as the miners make them (community, shadow,
    /// the kind's one route) is not stored. They never load with the
    /// routines the matcher sees. Returns how many were stored.
    pub fn add_mined_routines(
        &self,
        bundle_id: &str,
        version: Option<&str>,
        kind: MinedKind,
        routines: &[Routine],
    ) -> Result<usize, StoreError> {
        let key = key_of(bundle_id);
        if key.is_empty() {
            return Err(StoreError::Invalid("empty bundle id".into()));
        }
        let good: Vec<&Routine> = routines
            .iter()
            .filter(|r| well_formed_mined(r, &key, kind))
            .collect();
        self.write(|c| {
            c.execute(
                "DELETE FROM mined_routines WHERE bundle_id = ?1 AND kind = ?2",
                params![key, kind.segment()],
            )
            .map_err(engine)?;
            for r in &good {
                let body = serde_json::to_string(r).map_err(engine)?;
                c.execute(
                    "INSERT OR REPLACE INTO mined_routines
                     (bundle_id, id, kind, app_version, mined_ms, body)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        key,
                        r.id.as_str(),
                        kind.segment(),
                        version,
                        i64_ms(now_ms()),
                        body
                    ],
                )
                .map_err(engine)?;
            }
            Ok(())
        })?;
        Ok(good.len())
    }

    /// The stored mined routines, of one app or of all, each checked again
    /// (a row that no longer reads as a well-formed mined routine is left
    /// out). Always `shadow`.
    pub fn mined_routines(&self, bundle_id: Option<&str>) -> Result<Vec<Routine>, StoreError> {
        let c = self.conn();
        let mut st = c
            .prepare(
                "SELECT bundle_id, kind, body FROM mined_routines
                 WHERE (?1 IS NULL OR bundle_id = ?1) ORDER BY bundle_id, id",
            )
            .map_err(engine)?;
        let rows = st
            .query_map([bundle_id.map(key_of)], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(engine)?;
        let mut out = Vec::new();
        for row in rows {
            let (key, kind, body) = row.map_err(engine)?;
            let kind = match kind.as_str() {
                "scheme" => MinedKind::UrlScheme,
                "landmark" => MinedKind::Landmark,
                _ => continue,
            };
            if let Ok(r) = serde_json::from_str::<Routine>(&body) {
                if well_formed_mined(&r, &key, kind) {
                    out.push(r);
                }
            }
        }
        Ok(out)
    }
}
