# reflex-store

The local store for Reflex (work package WP6). `SqliteStore` implements
`reflex_types::Store` on one SQLite file, through `rusqlite` with the bundled
SQLite (decision D5). YAML is read with `serde_yaml_ng` (decision D11).

It holds routines, the entity cache, app maps, the per-app tier 3 backend,
the URL schemes of installed apps, and the recent run durations of each
routine. Everything stays on the machine: no telemetry and no network calls.

**No coordinates.** A routine stores intent, selectors and postconditions.
The shared types cannot hold a screen position and this schema adds no column
for one.

## Use

```rust
use reflex_store::{default_path, SqliteStore, Trust};
use reflex_types::Store;

let store = SqliteStore::open(default_path().unwrap())?; // ~/Library/Application Support/Reflex/reflex.sqlite
let jacks = store.find_entities("jack", None, None)?;    // most recently used first
let report = store.load_dir_with_trust("maps".as_ref(), Trust::Bundled)?;
```

`SqliteStore::open(path)` creates parent directories and the file, and turns
on WAL, `synchronous=NORMAL` and a 5 s busy timeout. `open_in_memory()` is for
tests. The connection sits behind a `Mutex`, so the store is `Send + Sync`.
Every write runs in an immediate transaction, so several stores or processes
can share one file.

### Behaviour

- `put_routine` runs `Routine::validate()` and rejects a fatal issue with
  `StoreError::Invalid`, writing nothing. `put_routine_checked` also returns
  the non-fatal issues as warnings. A routine whose source is not `app_map`
  can never take the id of an app-map routine (one in a bundled map, or a
  stored `app_map` routine): `Invalid`.
- `record_run` bumps `runs` (and `ok` when it passed), keeps the last 50
  durations of passing runs and stores their median in `stats.p50_ms` (with an
  even count, the mean of the two middle values, rounded down). Failed runs do
  not enter the median. One transaction.
- `set_status` and `set_promotion` are read-modify-write in one
  transaction; a routine that is not in the routine table is `NotFound`, so
  a routine inside a map can never be set active.
- `all_routines(status)`: the routine table plus every map's routines. The
  table wins on an id clash, **except** that nothing but an `app_map` routine
  overrides an `app_map` routine; a bundled map's routine wins over an
  external map's. Map routines keep the source their import gave them. The
  status filter applies after precedence. `routine(id)` follows the same
  rule: a non-`app_map` row never stands in for a bundled map's routine.
- Inherent methods, not on the trait: `put_routine_checked`,
  `put_imported_routines`, `put_app_map_with_trust`, `app_map_provenance`,
  `schema_version`, `load_dir`, `load_dir_with_trust`.
- Entities: the lookup key is the name trimmed and lowercased. The name is
  stored trimmed. One row per (name key, app, kind, identifiers): putting the
  same one again replaces it, while two Jacks with different identifiers are
  both kept. `find_entities` is an exact, case-insensitive match, most
  recently used first (`last_used` descending as text, unset last, insertion
  order on ties). No fuzzy matching and no model.
- App maps are stored whole with their provenance, `bundled` or `external`;
  their routines stay in the map. A map with a fatally invalid routine is
  refused. The trait's `put_app_map` cannot say where a map came from, so it
  stores it as **external**; trusted code calls
  `put_app_map_with_trust(map, Trust::Bundled)`. `app_map` and `app_maps`
  apply the external limits again when reading an external row.
- `plan_backend(app)`: the record set by `set_plan_backend` if any, else the
  `plan_backend` of the app's **bundled** map, else `None`. An external map
  never chooses the backend.
- URL schemes are stored trimmed and lowercased. `put_url_schemes` replaces a
  bundle's schemes (an empty list removes it). `apps_for_scheme` ignores case
  and returns bundle ids sorted.

### YAML loading

`load_dir_with_trust(dir, trust)` reads every `*.yaml` / `*.yml` under `dir`,
recursively, in path order. A file is an app map (top-level `bundle_id`), one
routine, or a list of routines; one document per file. A file with any fatal
issue loads nothing and is listed in `LoadReport::errors` with its path and
the routine id; non-fatal issues go to `LoadReport::warnings`. Map checks
also cover empty `app` / `bundle_id`, landmark shortcuts that are not key
chords, state `detect` texts that are not predicates, and duplicate routine
ids in one file.

### Trust (decision D21 and the trust-boundary review)

YAML is untrusted. A routine's trust fields (`source`, `status`, `stats`,
`promotion`) are never read from the file: they come from the import channel.

| | `Trust::Bundled` (the repo's `maps/`) | `Trust::External` (anything else, the default) |
|---|---|---|
| routine `source` (map or routine file) | `app_map` | `community` |
| routine `status` | as written | `shadow` |
| `stats`, `promotion` | reset | reset |
| routes with a direct call or a URL | kept | dropped (need approval) |
| map `url_schemes`, `plan_backend`, `links` | kept | dropped |
| map names a bundled map uses | kept | dropped |
| replace a bundled map of the same app | yes | refused |
| bundle id of a bundled map of another app | n/a | refused |
| routine id of an `app_map` routine | n/a | refused |
| landmarks, states, risk labels, UI routes | kept | kept |

Every change or drop is a warning in the load report, so an import is
explainable. Risk labels are kept because they can only raise risk.
Landmarks and states are kept because they describe the app and cannot widen
what Reflex may do; every step is still checked. An external map for an app
with no bundled map is stored as external with these limits: refusing it
would protect nothing more, since none of its widening fields survive.

Re-importing (same id, same source) keeps the measured `stats`. External:
an unchanged routine keeps its status and promotion; a changed one goes back
to `shadow` with no promotion. Bundled: promotion is kept; the file can always
lower the status and can raise it only with a changed definition, so a
routine demoted at run time stays demoted until it is fixed. An import never
replaces a routine of another source (a learned routine is never touched).

Validation runs after these overrides, so it checks what would be stored.
`load_dir(dir)` and `parse_yaml_file(path)` use `Trust::External`.

### File safety

Symbolic links are never followed, to a file or a directory; a link is
skipped with a warning. Files must be regular, at most `MAX_FILE_BYTES`
(1 MiB), opened as the same inode that was checked, and (on Unix) without
other hard links. At most `MAX_FILES` (10 000) files are read per load. A
routine id that an earlier file of the same load brought is an error for the
later file: the first in path order wins, nothing is silently replaced.
`parse_yaml`, `apply_trust`, `check_doc` and `parse_yaml_file_with_trust`
work without a database, for other packages and tests.

## Schema

Version 2. `schema_version` holds one row with the number of migrations
applied; opening applies missing ones inside one immediate transaction and
refuses a database newer than the build. Add a migration by appending to
`MIGRATIONS` in `src/schema.rs`.

| Table | Columns | Keys and indexes |
|---|---|---|
| `schema_version` | `version` | one row |
| `routines` | `id`, `status`, `app` (from `valid_for`), `body` (JSON) | PK `id`; index `status`; index `app` |
| `run_durations` | `seq`, `routine_id`, `elapsed_ms` | PK `seq` (autoincrement); index (`routine_id`, `seq`); last 50 passing runs per routine |
| `entities` | `seq`, `name_key`, `app`, `kind`, `ids_key` (canonical JSON of the sorted ids), `last_used`, `body` (JSON) | PK `seq`; unique (`name_key`, `app`, `kind`, `ids_key`); index `last_used` |
| `app_maps` | `app`, `bundle_id`, `body` (JSON), `provenance` (`bundled` or `external`; migration 2, existing rows become `external`) | PK `app`; index `bundle_id`; index `provenance` |
| `plan_backends` | `app`, `backend` | PK `app` |
| `url_schemes` | `scheme` (lowercase), `bundle_id` | PK (`scheme`, `bundle_id`); index `bundle_id` |

## Tests

From the workspace root:

```sh
CARGO_TARGET_DIR=target/reflex-store cargo test -p reflex-store
CARGO_TARGET_DIR=target/reflex-store cargo clippy -p reflex-store --all-targets -- -D warnings
cargo fmt -p reflex-store -- --check
```

Tests use in-memory databases and temporary directories only. They never
touch `~/Library`. The spec example routine is in
`tests/fixtures/spec_routine.yaml`.
