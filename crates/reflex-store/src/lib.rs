//! Local store for Reflex.
//!
//! [`SqliteStore`] implements [`reflex_types::Store`] on one SQLite file
//! (decision D5). It holds:
//!
//! - **Routines**, stored whole as JSON with indexed `id`, `status` and `app`
//!   columns, plus the last [`KEPT_DURATIONS`] durations of passing runs so
//!   `stats.p50_ms` is a real median.
//! - **The entity cache**: names the user says mapped to app identifiers.
//!   Lookup is a plain, case-insensitive, exact string match on the trimmed
//!   name. No model and no fuzzy matching. Two entries with the same name and
//!   app but different identifiers are both kept (stored ambiguity) and come
//!   back most recently used first.
//! - **App maps**, stored whole as JSON. Their routines stay inside the map.
//!   [`Store::all_routines`](reflex_types::Store::all_routines) gives the
//!   combined view, in which an app-map routine is never overridden by
//!   another source.
//! - The per-app tier 3 backend and the URL schemes installed apps register.
//!
//! Nothing here can hold a screen coordinate: the shared types have no field
//! for one and the schema adds none. Nothing leaves the machine.
//!
//! The [`yaml`](parse_yaml) functions parse and validate hand-written app maps
//! and routines without a database; [`SqliteStore::load_dir`] loads a whole
//! directory of them. YAML is untrusted: see [`Trust`] and [`apply_trust`].
//!
//! [`SqliteStore::load_at_start`] is the one call the app makes at start
//! (decision D30): the bundled maps embedded in the build, the user's own
//! routes folder and `entities.yaml`, and generated "open X" routines for
//! installed apps. See [`Startup`].
#![forbid(unsafe_code)]

mod everyday;
mod lookup;
mod menus;
mod phrases;
mod registry;
mod schema;
mod sqlite;
mod startup;
mod vocab;
mod yaml;

pub use everyday::{
    direct_call_names, direct_routines, edit_key_ids, everyday_routines, short_commands,
    standard_commands_of, standard_window_routines, system_routine_ids, system_routines, ItemTrust,
    ScannedShortcut, CLOSE_RISK, EMPTY_TRASH_RISK, LOCK_RISK, SESSION_RISK, SHORT_COMMAND_WORDS,
    SLEEP_RISK, STANDARD_SEGMENT, SWITCH_BACK_ID, SWITCH_BACK_TRIGGERS, WEB_SEARCH_ID,
    WEB_SEARCH_URL,
};
pub use lookup::{
    find_app, find_app_in, AppIndex, AppLookup, AppPlaces, FoundAppAdded, IndexedApp,
    SpotlightIndex, MAX_LOOKUP_RESULTS,
};
pub use menus::{
    menu_routines, menu_routines_with_skipped, MenuRoutines, MenuSkip, MENU_RISK,
    MENU_TITLE_ONLY_WORDS, MENU_UNSAFE_WORDS,
};
pub use phrases::{
    parse_phrase_file, templated, write_phrase_file, ExportContext, ExportedPhrase, HeldBack,
    HoldReason, Learned, PhraseExport, PhraseRefusal, PhraseResult, APP_PATTERN, APP_PLACEHOLDER,
    MAX_PHRASE_CHARS, MAX_PHRASE_WORDS, MIN_EXPORT_SUCCESSES,
};
pub use registry::{
    mine_landmarks, mine_url_schemes, verify_route, Mined, MinedKind, Unverified, Verification,
    VerifierSwitch, VerifyError, VerifyResult, VerifyWorld, VersionChange, WorldKind,
    MAX_LANDMARK_CHARS, MAX_LANDMARK_WORDS, MINED_RISK, SHARED_SCHEMES,
};
pub use schema::SCHEMA_VERSION;
pub use sqlite::{default_path, AppRouteTimes, SqliteStore, KEPT_DURATIONS, KEPT_ROUTE_TIMES};
pub use startup::{
    bundled_map_files, default_app_dirs, open_routine_for, open_routines, parse_entities,
    quit_routines, InstalledApp, Startup, StartupReport, UserFiles, ENTITIES_TEMPLATE,
    MAX_NAME_VARIANTS, NO_GENERATED_QUIT, OPEN_PHRASINGS, QUIT_TIMEOUT_MS,
};
pub use vocab::{
    project_key, project_terms, project_terms_in, ProjectEnv, SpokenForms, HAND_WRITTEN_CONFIDENCE,
    MAX_PROJECT_TERMS,
};
pub use yaml::{
    apply_trust, check_doc, parse_yaml, parse_yaml_file, parse_yaml_file_with_trust, FileIssue,
    LoadReport, ParsedFile, Trust, TrustNote, YamlDoc, MAX_FILES, MAX_FILE_BYTES,
};
