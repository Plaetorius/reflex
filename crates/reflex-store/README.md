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
  a routine inside a map can never be set active. A promotion is stored in
  the routine's JSON body with what the routine was learned from
  (`learned_from`, a one-way fingerprint per slot); a body from before it
  (absent, `null` or a bare number) reads as `None`.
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

### Time-to-done per route (amendment 2)

`goal`, `verb` and `stats.routes` are stored with the routine and round-trip
through SQLite and YAML. Per-route results live in their own tables, keyed by
routine id and route key (`link#0`, `ui#1`, from `Routine::route_key`), so
routines inside app maps (every bundled routine) are measured too. Every
read (`routine`, `routines`, `all_routines`, `app_map`, `app_maps`) fills
`stats.routes` from them.

- `record_route_run(id, route_key, ok, done_ms)` (inherent, not on the
  trait) records one run of one route and returns its `RouteStats`. `runs`
  and `ok` count every run. `done_p50_ms` is the median of the last 50
  (`KEPT_ROUTE_TIMES`) successful times **since the route's last failure**,
  and stays unset until there are 3 (`RouteStats::PROVEN_AFTER`) of them.
- **A failure costs a proven route its place.** It clears the route's kept
  times, so `proven_ms()` is `None` at once and the ladder order applies
  again until the route has succeeded three times in a row. The counters
  stay true counts. `NotFound` for an unknown routine or route key.
- `time_to_done_by_app()` (inherent) gives, per app and route kind (`api`,
  `link`, `ui`), the routes, runs, successes and the median of their kept
  successful times, for reports. The app is the map's app for a map routine,
  `valid_for` otherwise, `None` when there is neither.
- Imports never bring route evidence: `stats` (with `routes`) is reset. On a
  re-import, or any write of a routine or map, the records of a route whose
  definition changed under its key, or that disappeared, are dropped (a
  changed route proves itself again); unchanged routes keep theirs. Deleting
  a routine forgets its records.
- `record_run` (the routine-level counters and `p50_ms`) is unchanged and
  still works on the routine table only.

A routine with no `goal` gets the validation warning `no goal` in the load
report, bundled or external alike; it is never fatal here (the maps test
enforces goals for bundled files). A goal that does not parse is fatal.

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

App ids, display names and bundle ids are compared after trimming and
lowercasing. An external map whose app id equals a bundled app id or a
bundled display name, or whose bundle id is a bundled one, is refused. The
order of arrival does not matter: storing a bundled map re-checks every
external map in the same transaction (a conflicting one is deleted, one that
only shares display names loses them, each noted), and `app_map` / `app_maps`
apply the same exclusions again when reading.

Every change or drop is a warning in the load report, so an import is
explainable. When a bundled map arrives, a stored community routine with
the id of one of its routines is deleted, and so is a routine with such an id
inside a stored external map (in the same transaction, with a note); a
learned routine with that id is kept but hidden on every read. Risk labels are kept because they can only raise risk.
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

## Start-up loading (MVP, decision D30)

The app makes one call at start, and the same call again when a file
changes (no file watcher is needed):

```rust
let files = UserFiles::default_location().expect("HOME is set");
files.create_missing()?; // first run: routes/ and a commented entities.yaml
let apps = /* reflex_ax::scan_url_schemes over default_app_dirs(),
              mapped to InstalledApp { name, bundle_id, path } */;
let startup = Startup { user: Some(files), installed_apps: apps, verbose: false };
let report = store.load_at_start(&startup)?; // later: store.reload(&startup)?
println!("{report}");
```

It fails only on a database error. Everything else is in the
`StartupReport`: counts, overrides, skipped files or entries (each naming
the file, the routine or entry, and the reason), and warnings. The load
runs in this order, in one transaction:

1. **Bundled maps**, embedded in the build: `build.rs` lists every
   `maps/*.yaml` and `include_str!`s it (`bundled_map_files()`). The binary
   needs no files next to it, and bundled trust goes only to what was
   compiled in, never to a folder on disk that something else could write.
   Their warnings are hidden unless `verbose`. A bundled map of an app no
   longer embedded is removed.
2. **The user's routes folder**, `~/Library/Application Support/Reflex/routes/*.yaml`,
   with `Trust::User`: believed like a bundled map (routines may be
   `active`, links and calls kept) but stored with provenance `user`. A file
   with a fatal issue is skipped whole and start-up goes on; a comment-only
   file is ignored. A routine file may override a bundled routine of the
   same id, and a user map the bundled map of the same app; both are listed
   in `report.overrides`. The store holds what the files say now: a routine
   or map whose file was removed or broke is removed, and the bundled one
   comes back. A user file's `status` is taken on every load. "No goal" is
   allowed (D30) and hidden unless `verbose`.
3. **`entities.yaml`**, below. A bad entry is skipped; the others load.
4. **Installed apps**: one `open.<bundle id>` routine per app (triggers
   `open x`, `launch x`, `start x`, `switch to x`, `go to x`, `show x`,
   `bring up x`, `focus x`; goal and check
   `frontmost("<bundle id>")`; verb `open`; one launch-by-bundle-id step;
   `active`). Hand-written routines win trigger by trigger: a trigger any
   hand-written routine already has, or that is a negative of one of the
   app's hand-written routines, is dropped. A hand-written open does not
   suppress the generated one: `calendar.open` keeps "open calendar" and
   `open.com.apple.ical` gets "go to calendar" and the other phrasings and
   names (the same launch step, so it runs even when the hand-written open
   is shadow). These routines are held in memory only,
   come last in `all_routines`, and are rebuilt by every load.
   The same generator makes one `quit.<bundle id>` routine per app
   (triggers `quit x`, `close x`, `exit x`; one `quit: <bundle id>` step;
   goal and check `!running("<bundle id>")`, with a 5 s step timeout
   (`QUIT_TIMEOUT_MS`) for the app to exit; not reversible; the step
   declares no risk: the quit is a graceful terminate, so the app itself
   asks about unsaved work and the gate does not confirm it, while a fuzzy
   or misheard match still asks through the matcher's own confirm;
   `active`). The
   hand-written quits in the bundled maps keep their own marking. Each
   generated open lists `quit x`, `close x`, `exit x` as negatives and each
   quit lists `open x`, `launch x`, `switch to x`, `go to x`, so neither can
   match the other.
   `x` is every spoken name of the app, the full display name first (at
   most `MAX_NAME_VARIANTS`): the display name and the bundle's file name,
   folded (lower case, punctuation a word break, `&` "and"), without
   bracketed qualifiers ("T3 Code (Beta)" is also "t3 code"), and with
   trailing release words (beta, alpha, preview, nightly, canary, dev,
   insiders, desktop), "for mac" and version numbers taken off ("Xcode 16"
   is "xcode", "iTerm2" "iterm") unless what is left is a single generic
   word. A name of several words also gives its last word and its first
   word when they are distinctive: three letters or more and not generic
   ("google chrome" is "chrome"), and for the first word also a short word
   with a digit ("T3 Code" is "t3"); a common or vendor first word
   (`COMMON_FIRST_WORDS`: "the", "google", "microsoft", "apple", ...) never
   is. A name two installed apps would share is used for neither, unless
   it is the full name of exactly one of them ("code" stays VS Code's);
   `report.name_collisions` counts them, `report.collided_names` lists
   them when `verbose`. No quit is generated for Reflex (`dev.reflex.app`), the
   fixture, the Finder or system UI agents (`NO_GENERATED_QUIT`), and a
   hand-written quit of the same bundle id suppresses the generated quit
   whole (unlike open: `chrome.quit` and `mail.quit` are shadow on purpose,
   so no quit runs for those apps).

**On-demand app lookup.** `find_app(query)` finds an app the catalogue
does not know: the Spotlight index (`/usr/bin/mdfind` with fixed arguments
listing every application bundle; the query never reaches the process) plus
a fresh scan of the standard app folders, so an app installed after start
is found. Every path is resolved (symlinks followed) first. Only an app
whose real location is in a trusted folder (`AppPlaces::standard`: the
start-up scan's folders and their plain subfolders) comes back as
`AppLookup::One` or `Many` (at most 5: `/Applications` first, then most
recently used). When no trusted app matches, matches elsewhere on disk come
back as `Elsewhere`, to be named and not opened. Never returned at all:
`/tmp`, `/var`, `/Volumes`, `/System/Library`, the user's Downloads,
`Library/Caches` and Trash (a never-folder wins even inside a trusted one),
bundles inside other bundles, `LSUIElement` or `LSBackgroundOnly` apps,
Reflex, bundles without a bundle id, and apps whose name says they
uninstall or update. The quarantine attribute is not read. Names fold as
above; an exact name wins, then every query word in order, then a prefix.
`find_app_in(query, index, places)` takes any `AppIndex` (tests use a
fake). `open_routine_for(app, handwritten)` gives the generated open routine
(also for an app with a hand-written open: the phrasings that one lacks).
`SqliteStore::add_found_app(app)` adds the app to the in-memory catalogue
until the next load, only after checking it again on disk: real path in a
trusted folder, the same bundle id in its `Info.plist`, and no other copy
of that bundle id in the catalogue; otherwise `FoundAppAdded::Refused`. The
generated routine still launches by bundle id, which the system resolves
again when it runs. Nothing is logged and paths are not recorded.
`OPEN_PHRASINGS` lists the open phrasings.

**Menu routines.** `menu_routines(app, items)` (pure) makes one routine per
usable menu item: id `menu.<bundle id>.<path slug>`, trigger the title
lowered without ellipsis or trailing punctuation ("<parent menu> <title>"
when two items share a title), verb the frame the title starts with (else
`open`), route `ui#0` bring the app forward then press the shortcut, route
`ui#1` bring it forward then press the menu item by role and exact title
(only when the title is unique). Goal and checks `frontmost("<bundle id>")`
(weak but honest), command steps `always`, reversible, active. Never
generated: any item with a word of `MENU_UNSAFE_WORDS` (destroy, send,
leave the machine, money, session, software, move, record) in any element of
its path, a reserved shortcut (`cmd+q`, `cmd+shift/option+w`,
`cmd+delete`), the Apple menu, Services and recent-item lists;
`menu_routines_with_skipped` gives the reasons. Disabled items are kept.
`add_menu_scan(bundle, version, &MenuRoutines)` stores a whole scan: the
routines (schema 8, replacing the app's earlier rows; only well-formed menu
routines) and the shortcut of every item, kept or left out
(`MenuRoutines::shortcuts`, schema 9 `menu_scans.shortcuts`: the chord and
which standard command the item clearly is, never the title), and the menu
path of each routine (`MenuRoutines::paths`, schema 11
`menu_routines.path`: titles from the top-level menu down to the item,
e.g. `["View", "Zoom In"]`, never positions).
`menu_item_path(&RoutineId) -> Option<Vec<String>>` reads it back, so the
app can show "View › Zoom In"; `None` for a routine that is not a stored
menu routine, or one saved without a path (before schema 11, or through
`add_menu_routines`): such scans still load.
`add_menu_routines(bundle, version, routines)` stores the routines only,
and the app then gets no standard window commands nor menu paths;
`menu_scan_state`, `forget_menu_routines`; they load with the generated
routines at every start, after hand-written, open and quit routines, which
keep any trigger a menu routine also has.

**Standard window commands.** Every app with a menu scan also gets
`standard_window_routines` at load: `menu.<bundle id>.standard.<name>`
for hide (`cmd+h`, goal `!frontmost`), minimize (`cmd+m`), full screen
(`ctrl+cmd+f`), close window and close tab (`cmd+w`, risk `close`: the gate
asks every time), new window (`cmd+n`) and new tab (`cmd+t`). They are menu
routines, so a bare trigger matches only while the app is in front. A
scanned item wins: a command is left out when the scan has its trigger, or
when any item of the scan, kept or left out (an unsafe "Delete", a private
or dynamic menu item), has its shortcut and is not clearly that command
(`standard_commands_of`: by words for a usable item, by the whole title for
a private one, never for an unsafe one). A scan stored without its
shortcuts (before schema 9, or through `add_menu_routines`) gives no
standard command until the app is scanned again. Hide, minimize, full
screen and close window run their direct call first (`app.hide`,
`window.minimize`, `window.full_screen`, `window.close`) and keep the
shortcut as the second route; a shortcut the scan shows taken removes only
that keyboard route. Hide, minimize and full screen are
active; close, new window and new tab are shadow until a live run. Not
stored; gone when the scan is forgotten.

**Everyday routines.** `everyday_routines` adds, at every load and with no
`valid_for`: `switch.back` ("switch back", "go back", "previous app"; the
app's session runs the previous app's open routine in its place) and
`web.search` ("search for {text}", "google {text}": opens
`WEB_SEARCH_URL` in the default browser, the query percent-encoded by
`render_url`; the open step has no check, as the default browser is not
known). Hand-written triggers and ids win.

**System routines.** `system_routines` adds, at every load and with no
`valid_for`, one `call` route each (the call name is the routine id,
carried out by `reflex_act::system`): `system.volume_up` ("volume up",
"louder"), `system.volume_down` ("volume down", "quieter"), `system.mute`,
`system.unmute`, `media.play_pause` ("play", "pause", "play pause"),
`media.next` ("next track", "next song"), `media.previous` ("previous
track"), all active; `system.lock_screen` ("lock the screen", "lock my
mac"; risk `lock`, so the gate asks every time) and `system.screenshot`
("take a screenshot", opens the system toolbar), shadow. A trigger that a
hand-written routine has is dropped. A menu command of the same words
("Play") no longer takes the words: both routines exist, and the matcher
ranks the front app's own routine first. The third argument of
`system_routines` is ignored and stays only for existing callers.

**Direct routines (plan v2, 9.4).** `direct_routines` adds, the same way,
one global `call` routine per row of the `DIRECT` table in `everyday.rs`
(`direct_call_names` lists them): `window.minimize`, `window.restore`,
`window.full_screen`, `window.exit_full_screen`, `window.left_half`,
`window.right_half`, `window.top_half`, `window.bottom_half`,
`window.maximize`, `window.center`, `window.new_by_menu` (the "New
Window" menu item only), `app.hide`,
`system.dark_mode_toggle`,
`system.spotlight`, `system.mission_control`, `system.show_desktop`,
`system.brightness_up` and `_down` (active); `window.close` (risk
`close`), `system.sleep` (risk `sleep`), `finder.empty_trash` (risk
`erase`), `system.log_out`, `system.restart`, `system.shut_down` (risk
`system`) and `system.screenshot_selection` (shadow); the labels are the
executor's own for these calls. They need no
menu scan and act on the frontmost app. They have no goal and no keyboard
fallback: the frontmost app cannot be named at load. Only a hand-written
routine takes their words; a menu command of the same words is kept beside
them. To ship
without a call, delete its row: the standard commands read their direct
call from the same table.

**Route registry, offline parts (plan v2, 14; `registry.rs`, schema 10).**

- *Re-verification on app update.* `note_app_version(bundle, version)`
  records the version an app reports (opaque; the same notion as the menu
  scan's version) and returns a `VersionChange`. At read, an active routine
  is lowered to `shadow` when its evidence is from another version: a menu
  routine (scanned or standard) whose scan was made on another version, or
  any routine whose last live verification failed (whatever versions are
  known), ran on another version, or cannot be tied to the current one
  (record without a version while the app's version is known, or with one
  while none was noted: fail closed). A pass with neither version known (a
  routine with no app) counts. Nothing is rewritten: a scan of the new
  version or a live pass on it lifts the gate. `unverified_routines` lists
  which and why. A fake verification never lifts or lowers anything.
  Routines without a scan or a live record (the bundled maps today) are
  not gated. A menu scan is compared only once the app's current version
  was noted: the app does not note versions yet, and failing closed there
  would turn every menu routine off.
- *Verifier.* `VerifyWorld` runs a route and answers predicates;
  `verify_route` runs one route and checks the routine's goal (else the
  route's last postcondition), giving a `Verification` (time, world, app,
  app version, pass/fail/unchecked, time-to-done on a pass);
  `SqliteStore::verify_route` stores it next to the route (table
  `route_verifications`, last record per route and world). A live world is
  refused before anything runs unless `VerifierSwitch { live: true }`
  (needs the human's go-ahead), and always for a step whose declared risk
  is not `menu` or `mined`. A routine with no goal is `unchecked` and
  nothing runs.
- *Mining.* `mine_url_schemes` (declared schemes; shared ones such as
  `https` and malformed names left out) gives `open <scheme>://` with goal
  the app frontmost; `mine_landmarks` (toolbar buttons of a tree handed in,
  with a plain, unique developer identifier and a short label free of
  unsafe words) gives launch, then press by role and identifier with risk
  `mined` (the gate asks every time). All are `community`/`shadow`, stored
  by `add_mined_routines` in `mined_routines`, re-checked on read, never
  loaded with the routines the matcher sees, never added to the URL scheme
  allowlist. Selectors and goals only, no positions.

**Learned phrases (D38).** `learn_phrase` stores a wording for an existing
routine (table `learned_phrases`, schema 7, keyed by the normalized
phrase). Refused: a bundled origin; an empty phrase, over 120 characters or
16 words, or with a control character; a placeholder that is not one of the
routine's slots (or any placeholder when `template` is false); a literal
phrase (`template: false`) for a routine with slots; a routine that does not
exist or is irreversible (`reversible: false`, a declared risk, a quit step,
or the verb quit, close, exit, send, delete, remove, pay, buy, post or
publish, so the hand-written quits are refused though marked reversible); a phrase that is already a trigger or bundled phrase, or a negative
or opposite of a routine of the same app; a phrase learned for another
routine, unless taught by the user. `record_phrase_result` counts a run and
deletes a phrase left with more failures than successes;
`forget_phrase`, `learned_phrases`. Every `all_routines` adds the bundled
phrases, then the learned ones, as triggers, unless a phrase is already a
trigger or negative of any routine, its routine is irreversible (same rule),
or it is a literal phrase on a routine with slots; status never changes. `templated(text, slots, routine)` replaces each slot value by
`{name}`, or gives `None` when a value is not in the text.

**Export (D39).** `export_shareable(&ExportContext)` returns what may ship
and what is held back, with a fixed reason; it writes and sends nothing.
An allowlist: shareable (a template, not taught by hand), at least 2
successes and no failure; a bundled routine, or a generated `open.<bundle
id>` routine whose app name becomes `{app}` against the pattern
`open.{app}`; no entity name, vocabulary term or spoken form (installed-app
names aside), alias or context term, as whole words; every other word from
the bundled maps' triggers, negatives, opposites and landmark names or a
fixed list of common English words, numbers only 0 to 31, no `@ / \ . :`;
not already bundled, generated or kept. `write_phrase_file` and
`parse_phrase_file` read and write `maps/phrases.yaml`: a header comment and
`phrases:`, one `- { phrase: "...", routine: "..." }` per line. The file is
embedded at build like the maps (and is not read as a map); its
`open.{app}` entries reach every generated open routine.

The app scan itself is `reflex_ax::scan_url_schemes` (it already reads the
bundle id, display name and path of every `.app` in a folder and its
subfolders); the store takes its result and does not scan.

### A routes file, by example

Any file of `routes/` holds one routine, a list of routines, or a whole app
map (the format of `maps/`, see `maps/README.md`):

```yaml
# routes/obsidian.yaml
- id: obsidian.vault
  verb: open
  triggers: ["open my vault", "show my vault"]
  reversible: true
  status: active                  # a user file may say active
  valid_for: { app: obsidian }
  routes:
    - via: ui
      steps:
        - { launch: md.obsidian, expect: 'frontmost(obsidian)' }

- id: slack.open                  # same id as a bundled routine: overrides it
  verb: open
  triggers: ["open slack", "slack"]
  reversible: true
  status: active
  routes:
    - via: ui
      steps: [{ launch: com.tinyspeck.slackmacgap, expect: 'frontmost(slack)' }]
```

### `entities.yaml`, by example

```yaml
- name: Jack Smith            # what you say
  aliases: [jack, jacky]      # optional
  app: slack                  # the app id its routes use
  kind: contact               # contact or channel (any slot type is accepted)
  id: { team_id: T00000000, user_id: U00000001 }   # named ids the routes use

- name: Mum
  app: messages
  kind: contact
  id: "+00 000 000 000"       # one value: stored as `id`

- name: standup
  app: example
  kind: channel
  link: "example://channel/00000000"               # stored as `link`
```

Every name and alias becomes one entity with `resolved_by: user`. A cached
entity with the same name, app, kind and ids never overwrites a file entry
(only its last use moves forward). Unknown fields are refused, so a typo
such as `alias:` is reported. `data/entities.example.yaml` is this
example; `data/entities.template.yaml` (`ENTITIES_TEMPLATE`) is the
commented file `create_missing` writes, never over an existing one.

## Vocabulary (decision D35)

Terms the speech model may mishear, kept locally for the corrector in
`reflex-match`.

- **Rows.** One row per `(canonical, source)`, so each source adds and
  removes its own. `vocabulary()` returns one `Term` per canonical: source =
  the highest ranked that has it, any source that may not leave the
  machine (`may_leave_the_machine_for_spoken_forms()` false) above any that
  may, then user, entity, project name, installed app, project; spoken forms = the union; `last_used` =
  the latest; aliases belong to the canonical. On-screen terms are refused
  (`Invalid`): they live in the app's memory only.
- **Automatic sources.** `load_at_start_with_vocabulary(startup, &gen)` /
  `reload_with_vocabulary` run the start-up load and, in the same
  transaction, sync installed app names and entity names (entries of
  `entities.yaml` and names cached at run time); each entry's `aliases`
  become hand-written aliases. `load_at_start` alone leaves the vocabulary
  alone, so existing callers are unchanged.
- **Spoken forms.** The caller's generator (`&dyn Fn(&str) -> Vec<String>`)
  runs once when a row is added, never for a stored row.
  `terms_without_extra_forms(source)` and `add_spoken_forms(canonical,
  forms)` let a background job add model-made forms once. The former
  returns merged terms and never a canonical that has any row from a source
  that may not leave the machine: a name that is both a person and an app
  is never sent.
- **Removal.** A term gone from its source is deleted, unless its canonical
  has a learned alias or it has a `last_used`: then it is kept, marked
  stale, still returned, fresh again if it comes back, and removed by
  `forget_vocabulary`.
- **Aliases.** `add_alias` stores, or returns `Some(owner)` when `heard`
  already means another canonical (the caller decides; `remove_alias`
  exists). `set_alias_confidence` clamps to 0..=1; a hand-written alias is
  pinned at 1.0 and an undo leaves it there. `touch_term(canonical, now)`
  sets the last use.
- **Change counter.** `vocabulary_version()` moves on every change that
  `vocabulary()` would show, except `touch_term`, so the corrector's index
  is not rebuilt after every request.
- **Projects.** `project_terms(dir)` reads only names from Cargo.toml,
  package.json, pyproject.toml, requirements.txt, go.mod and Package.swift,
  the directory name and the remotes' repository names from `.git/config`.
  **Dependency names are never sent** (D37): only installed app names may
  go to the cloud model for extra spoken forms
  (`TermSource::may_leave_the_machine_for_spoken_forms`), and
  `terms_without_extra_forms` returns nothing else. The deterministic
  spoken forms are made on the machine for every term.

  A dependency is still labelled `Project` or `ProjectName`, locally only.
  `Project` means **no redirect was found**, not "proven public": there are
  many ways to point a package manager at another registry, and this scan
  checks only those listed below. The label must not be used to re-enable
  sending dependency names (see the known limits below). One function
  decides (`is_public_dependency`):

  | Ecosystem | Public only when |
  |---|---|
  | Cargo | a plain version, or `{ version, features, optional, default-features }` (no `package` rename); no `[registries]`, `[source]`, `[patch]` or `[replace]` in the manifest |
  | Poetry | the same, with `extras`, `python`, `markers` |
  | npm | an unscoped name with a plain semver range; no `publishConfig.registry`, no `workspaces` |
  | Python (PEP 508) | name, extras, version and marker only; no option line in `requirements.txt`, no `tool.uv` index or sources, no Poetry/PDM source |
  | Go | a module under `golang.org/x/`, `google.golang.org/`, `k8s.io/`, `sigs.k8s.io/` or `go.uber.org/` (vanity domains of one organisation each); github.com and other general hosts are private |
  | Swift | never: a `url:` package may be on any git host |

  An ecosystem is also entirely private when a redirect is found in:

  - registry configuration in the project directory or any ancestor up to
    the repository root (the nearest one holding `.git`; never above home):
    `.cargo/config(.toml)`, `.npmrc`, `.yarnrc.yml`, `.yarnrc`,
    `bunfig.toml` (naming a registry, scope, source or patch), and
    `pnpm-workspace.yaml`, `uv.toml`, `poetry.toml`, `pip.conf`, `pip.ini`,
    `go.env` (present at all);
  - user-level configuration: the Cargo home's `config(.toml)`,
    `~/.npmrc`, `~/.yarnrc(.yml)`, `~/.bunfig.toml`, pip's `pip.conf`
    (XDG, `~/.pip`, `~/Library/Application Support/pip`), uv's `uv.toml`,
    Poetry's `config.toml`, Go's `env` file;
  - the environment: `CARGO_REGISTRIES_*`, `CARGO_REGISTRY_*`,
    `CARGO_SOURCE_*`, `npm_config_*registry*`, `YARN_NPM_REGISTRY*`,
    `BUN_CONFIG_REGISTRY`, `PIP_INDEX_URL`, `PIP_EXTRA_INDEX_URL`,
    `PIP_FIND_LINKS`, `PIP_CONFIG_FILE`, `UV_INDEX*`, `UV_DEFAULT_INDEX`,
    `POETRY_REPOSITORIES_*`, `GOPRIVATE`, `GONOSUMDB`, `GONOPROXY`,
    `GOPROXY`, `GOINSECURE`, `GOENV`, when set and not empty.

  A configuration file that exists but cannot be read (a symbolic link,
  too large) counts as a redirect. These files are read only to decide,
  never for names; no path or content is kept. `project_terms(dir)` uses
  this process's home and environment; `project_terms_in(dir, &env)` takes
  them explicitly (tests use an empty one).

  Known limits, not scanned (left as they are since D37 made the label
  local only):

  - manifests in ancestor directories with `[patch]`, `[source]` or
    registry tables (only the project's own manifests are read);
  - Cargo configuration above the repository root (Cargo reads every
    ancestor's `.cargo/config.toml`; the scan stops at the root);
  - npm and yarn variables that move the configuration file itself:
    `npm_config_userconfig`, `npm_config_globalconfig`, `npm_config_prefix`,
    `YARN_RC_FILENAME`.
  A manifest line the scanner cannot read makes that ecosystem's names
  private. The project's own names (directory, remotes, package names,
  workspace members) are always `ProjectName`. A name found both ways is
  `ProjectName`. Each file read
  is a regular file directly in `dir`, never read through a symbolic link;
  at most 500 names are kept; it refuses the home directory, a filesystem root and a
  symbolic link, and runs no git. `set_project_terms(dir, terms, &gen)`
  records them under `project_key(dir)`, a 64-bit FNV-1a hash of the
  canonical path: a pseudonym, not a secret.
- **Forget.** `forget_vocabulary()` clears learned aliases, every last use
  and stale terms; generated terms and their forms stay.

## Schema

Version 6. `schema_version` holds one row with the number of migrations
applied; opening applies missing ones inside one immediate transaction and
refuses a database newer than the build. Add a migration by appending to
`MIGRATIONS` in `src/schema.rs`.

| Table | Columns | Keys and indexes |
|---|---|---|
| `schema_version` | `version` | one row |
| `routines` | `id`, `status`, `app` (from `valid_for`), `body` (JSON), `origin` (`user` for a routine from the user's routes folder; migration 4) | PK `id`; index `status`; index `app` |
| `run_durations` | `seq`, `routine_id`, `elapsed_ms` | PK `seq` (autoincrement); index (`routine_id`, `seq`); last 50 passing runs per routine |
| `entities` | `seq`, `name_key`, `app`, `kind`, `ids_key` (canonical JSON of the sorted ids), `last_used`, `body` (JSON), `origin` (`file` for an entry of `entities.yaml`; migration 4) | PK `seq`; unique (`name_key`, `app`, `kind`, `ids_key`); index `last_used` |
| `app_maps` | `app`, `bundle_id`, `body` (JSON), `provenance` (`bundled`, `user` or `external`; migration 2, existing rows become `external`) | PK `app`; index `bundle_id`; index `provenance` |
| `plan_backends` | `app`, `backend` | PK `app` |
| `route_stats` | `routine_id`, `route_key`, `app`, `kind`, `runs`, `ok`, `done_p50_ms` (migration 3) | PK (`routine_id`, `route_key`); index (`app`, `kind`) |
| `route_times` | `seq`, `routine_id`, `route_key`, `done_ms` (migration 3) | PK `seq` (autoincrement); index (`routine_id`, `route_key`, `seq`); last 50 successes since the last failure |
| `terms` | `canonical`, `source`, `spoken_forms` (JSON), `extra_forms`, `last_used` (Unix ms), `stale`, `projects` (JSON list of project hashes, never paths) (migration 5) | PK (`canonical`, `source`) |
| `term_aliases` | `heard` (normalized), `canonical`, `confidence`, `origin` (migration 5) | PK `heard`; index `canonical` |
| `vocab_version` | `version`: change counter (migration 5) | one row |

Migration 6 re-tags every stored `project` term as `project_name`: rows
from before the split cannot tell a public dependency from a private name,
so they take the strict reading; the next `set_project_terms` adds the
public dependencies back as `project` (their forms generated once).

| `url_schemes` | `scheme` (lowercase), `bundle_id` | PK (`scheme`, `bundle_id`); index `bundle_id` |

Migration 6 re-tags every stored `project` term as `project_name`: rows
from before the split cannot tell a public dependency from a private name,
so they take the strict reading; the next `set_project_terms` adds the
public dependencies back as `project` (their forms generated once).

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
