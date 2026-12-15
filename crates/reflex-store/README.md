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
  the non-fatal issues as warnings.
- `record_run` bumps `runs` (and `ok` when it passed), keeps the last 50
  durations of passing runs and stores their median in `stats.p50_ms` (with an
  even count, the mean of the two middle values, rounded down). Failed runs do
  not enter the median. One transaction.
- Inherent methods, **not on the `Store` trait**: `set_status`,
  `set_promotion` (read-modify-write in one transaction; `NotFound` for a
  routine that is not in the routine table), `all_routines(status)` (routine
  table plus every map's routines; the table wins on an id clash, map
  routines come back with `source: app_map`, the status filter applies after
  precedence), `schema_version`, `load_dir`, `load_dir_with_trust`.
- Entities: the lookup key is the name trimmed and lowercased. The name is
  stored trimmed. One row per (name key, app, kind, identifiers): putting the
  same one again replaces it, while two Jacks with different identifiers are
  both kept. `find_entities` is an exact, case-insensitive match, most
  recently used first (`last_used` descending as text, unset last, insertion
  order on ties). No fuzzy matching and no model.
- App maps are stored whole; their routines stay in the map. `put_app_map`
  rejects a map with a fatally invalid routine.
- `plan_backend(app)`: the record set by `set_plan_backend` if any, else the
  `plan_backend` of the app's map, else `None`.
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

YAML is untrusted. Whatever the file says, every routine loaded from it gets
default `stats` and `promotion`, and map routines get `source: app_map`.

| Trust | `status` | standalone `source` |
|---|---|---|
| `Trust::Bundled` (the repo's `maps/`) | kept as written | kept as written |
| `Trust::External` (anything else, the default) | forced to `shadow` | forced to `community` |

Validation runs after these overrides, so it checks what would be stored.
`load_dir(dir)` and `parse_yaml_file(path)` use `Trust::External`.
`parse_yaml`, `apply_trust`, `check_doc` and `parse_yaml_file_with_trust`
work without a database, for other packages and tests.

## Schema

Version 1. `schema_version` holds one row with the number of migrations
applied; opening applies missing ones inside one immediate transaction and
refuses a database newer than the build. Add a migration by appending to
`MIGRATIONS` in `src/schema.rs`.

| Table | Columns | Keys and indexes |
|---|---|---|
| `schema_version` | `version` | one row |
| `routines` | `id`, `status`, `app` (from `valid_for`), `body` (JSON) | PK `id`; index `status`; index `app` |
| `run_durations` | `seq`, `routine_id`, `elapsed_ms` | PK `seq` (autoincrement); index (`routine_id`, `seq`); last 50 passing runs per routine |
| `entities` | `seq`, `name_key`, `app`, `kind`, `ids_key` (canonical JSON of the sorted ids), `last_used`, `body` (JSON) | PK `seq`; unique (`name_key`, `app`, `kind`, `ids_key`); index `last_used` |
| `app_maps` | `app`, `bundle_id`, `body` (JSON) | PK `app`; index `bundle_id` |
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
