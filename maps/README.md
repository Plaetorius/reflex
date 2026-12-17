# maps/

Hand-written app maps shipped with Reflex (work package WP9). Each file is
one app map: the app's bundle id, URL schemes, link templates, landmarks
(named selectors and shortcuts), states, entity kinds and the routines
published with it. The store loads this directory with `Trust::Bundled`, so
a routine keeps the `status` written here. Anything loaded from elsewhere is
forced to `shadow` and loses its links and calls (D13, D21).

| File | App id | Bundle id | Routines | Active |
|---|---|---|---|---|
| `fixture.yaml` | `fixture` | `dev.reflex.fixture` | 11 | 11 |
| `slack.yaml` | `slack` | `com.tinyspeck.slackmacgap` | 5 | 1 |
| `finder.yaml` | `finder` | `com.apple.finder` | 13 | 1 |
| `safari.yaml` | `safari` | `com.apple.Safari` | 2 | 1 |
| `chrome.yaml` | `chrome` | `com.google.Chrome` | 3 | 1 |
| `mail.yaml` | `mail` | `com.apple.mail` | 6 | 1 |
| `system-settings.yaml` | `system_settings` | `com.apple.systempreferences` | 18 | 15 |
| `obsidian.yaml` | `obsidian` | `md.obsidian` | 11 | 1 |
| `notes.yaml` | `notes` | `com.apple.Notes` | 8 | 1 |
| `calendar.yaml` | `calendar` | `com.apple.iCal` | 16 | 5 |
| `discord.yaml` | `discord` | `com.hnc.Discord` | 2 | 0 |

95 routines, 84 of them outside the fixture; 38 active. The System Settings
pane routines are system routes (plan v2, 9.4): one link and no slot, so
they answer from any app in front ("open sound settings", "wifi settings",
"open settings for displays"); their goal only says System Settings is in
front. "Do not disturb" opens the Focus pane: nothing public turns a Focus
on or off without a click or a private API, so no routine claims to. Discord's two
routines (D47) take the recipient only from the user's `entities.yaml`
(app `discord`, kind `contact`, `id.title` the exact conversation title;
a group chat is listed like a contact): see the header of `discord.yaml`. Obsidian, Notes and Calendar
are the MVP apps; their maps are written from the real-app trial of
2026-12-15 (`crates/reflex-trials`).

## The format, by example

```yaml
app: fixture                      # short app id, used by frontmost(...) and valid_for
bundle_id: dev.reflex.fixture
names: [Fixture]                  # what the user may call the app
url_schemes: [reflexfixture]      # every scheme an `open` step uses (file: excepted)
entities: [Contact]               # kinds of entity the app has
links:                            # deep links, identifiers only, never names
  - { name: conversation, url: "reflexfixture://user?id={user_id}" }
landmarks:                        # named elements: a selector, a shortcut or both
  - { name: search, selector: { role: TextField, identifier: search }, shortcut: cmd+k }
states:                           # predicates that detect a state
  - { name: no_conversation, detect: 'window.title == "Fixture"' }
routines:
  - id: fixture.open_conversation # always <app>.<name>
    verb: open                    # amendment 2 verb frame
    triggers:                     # at least two; {slot} placeholders
      - "open the fixture conversation with {person}"
      - "open a fixture conversation"   # slot left empty: missing: ask
    negatives:                    # close phrases that must not match
      - "close the fixture conversation"
    opposites:                    # each one is a trigger of the opposite routine
      - "close the fixture conversation"
    slots:
      person: { type: Contact, app: fixture, resolve: entity_cache, missing: ask }
    goal: 'window.title == "Fixture - {person}"'  # true when done; checked first
    reversible: true
    status: active                # active | shadow
    valid_for: { app: fixture }
    routes:                       # default order is the ladder: api, link, ax, keyboard, pixel
      - via: link
        open: "reflexfixture://user?id={person.user_id}"
        expect: 'window.title == "Fixture - {person.name}"'
      - via: ui
        steps:
          - { press: cmd+k, expect: 'focused(id=search)' }
          - ax_set: { target: { identifier: search }, value: "{person}" }
            expect: 'count(role=Row, title~="{person}") >= 1'
          - { press: return, expect: 'window.title contains "{person}"' }
```

A step is one action key (`call`, `open`, `launch`, `quit`, `ax_press`,
`ax_focus`, `ax_set`, `press`, `type`, `choose`, `scroll`, `click`) plus
`expect` (the check), and optionally `risk`, `via` and `timeout_ms`.
Predicates follow the grammar in `crates/reflex-types/src/predicate.rs`.
Slot values are filled in after parsing (D7), and slot values in URLs are
percent-encoded.

## Rules

1. **Goal and verb (amendment 2).** Every routine has a `goal`, the end
   state the user sees, and a `verb` from the frame list: open, show,
   switch to, close, quit, search, find, play, pause, type, message, send,
   reply, delete. The goal is checked before acting, so a routine whose goal
   already holds does nothing. A step whose `expect` already holds is
   skipped. A routine must therefore have a goal and checks that are false
   before it acts. A keyboard shortcut whose only possible check is "the app
   is frontmost" would never run, so such shortcuts are left out of the
   routines and kept as landmarks only.
2. **Opening an app.** The store generates "open / launch / switch to X"
   for every installed app (a direct launch by bundle id), and a
   hand-written routine that launches the same bundle wins. A map keeps a
   hand-written `<app>.open` only when it adds something: one `launch` step
   with the map's `bundle_id`, goal `frontmost(<app>)`, plus negatives, an
   opposite (`quit`), extra phrasings, or a status. Kept: fixture, Slack,
   Finder, Safari, Chrome, Mail and System Settings (negatives, the quit
   opposite, extra phrasings such as "open my email"), and Calendar
   (negatives and "launch apple calendar"; active, its launch passed 3 of 3
   in the trial).
   Left to the generated routine: Obsidian and Notes, whose launches passed
   in the trial. A deep-link route never starts with a launch step, because
   the link opens the app itself.
3. **Every step is checked.** An `active` routine has no unchecked step
   (`debt()` is zero).
4. **Risk.** Every irreversible step carries a `risk` label (send, delete,
   archive, empty trash and the like), and a routine is `reversible: false`
   exactly when one of its steps has a risk label. The send and delete
   frames are irreversible. Labels only raise risk; the gate still reads
   every target.
5. **Selectors, never coordinates.** Real-app accessibility identifiers are
   never invented. The only titles used are menu titles that Apple documents.
6. **No secrets.** No routine targets a secure field, a password or the
   keychain. The Passwords pane is deliberately absent.
7. **Verified or shadow.** The fixture routines are run end to end against
   the headless `FixtureWorld` (below), so they are `active`. Nothing was run
   against a real app: no accessibility permission here, and nothing sends
   input to a real app without the human's go-ahead. A real-app routine that
   depends on UI structure (accessibility, keyboard focus, menu or window
   titles) is `shadow` and carries the comment
   `# unverified: needs a live check (...)`. A real-app routine may be
   `active` only when it is reversible, uses only a documented launch or
   URL, and has a goal that needs no UI assumption. Today those are the
   six `<app>.open` routines.

   One narrow exception: a real-app routine that needs the UI may be
   `active` when every one of its routes passed a real-app trial, recorded
   in its block as
   `# trial-evidence: <date> route=<route key> runs=<n> ok=<n> results=<files>`
   with at least 3 runs, all passing, and result files under
   `crates/reflex-trials/results/` (26 routines as of 2026-12-15; run
   `grep -l trial-evidence maps/*.yaml`). Lines name
   the map's route key; `trial-route=` gives the trial's key when the order
   differs. An evidence line is written only for the
   checks the trial actually evaluated: a run that delivered a command
   without the map's check does not count as evidence for that check. A step that creates something (a new
   note) carries `always: true` so it is never skipped because its check
   already holds.

   **Candidates.** The everyday routines added on 2026-12-15 to the
   Obsidian, Notes and Calendar maps were never run. The types have no
   "candidate" status, so they are `shadow` with the usual comment, and
   each file's block of candidates says so in a header.

   **`always` and the goal.** When any step of a routine is `always`, the
   executor skips the goal check before acting and checks the goal only
   afterwards. The candidates use this for commands that act every time:
   toggles, moving to the next period, and opening an input (quick
   switcher, command palette, search). Then a step that opens an input is
   never skipped because some other text field already has focus, and
   typing only follows a check that the input has focus.
8. **Sources.** Every URL scheme, pane id and shortcut has its source URL in
   a comment in its file. Anything that could not be verified was left out,
   and each file's header says what and why.

## Every routine

Top rung is the fastest route by the ladder. "Verified" means: `e2e` for
the fixture (run through the executor), `docs` for an active real-app
routine built only from documented launches or URLs, `no` for shadow.

| App | Routine | Triggers | Top rung | Status | Reversible | Risk | Verified |
|---|---|---|---|---|---|---|---|
| fixture | `fixture.search_contacts` | 4 | ax | active | yes | - | e2e |
| fixture | `fixture.clear_search` | 3 | ax | active | yes | - | e2e |
| fixture | `fixture.open_conversation` | 4 | link | active | yes | - | e2e |
| fixture | `fixture.close_conversation` | 3 | ax | active | yes | - | e2e |
| fixture | `fixture.send_message` | 4 | api | active | no | send | e2e |
| fixture | `fixture.delete_transcript` | 3 | link | active | no | delete | e2e |
| fixture | `fixture.mute` | 3 | ax | active | yes | - | e2e |
| fixture | `fixture.unmute` | 3 | ax | active | yes | - | e2e |
| fixture | `fixture.open` | 3 | link (launch) | active | yes | - | e2e |
| fixture | `fixture.quit` | 2 | link (quit) | active | no | delete | e2e |
| fixture | `fixture.reset` | 3 | link | active | no | delete | e2e |
| slack | `slack.open` | 3 | link (launch) | active | yes | - | docs |
| slack | `slack.quit` | 3 | link (quit) | shadow | yes | - | no |
| slack | `slack.open_channel` | 3 | link | shadow | yes | - | no |
| slack | `slack.open_dm` | 3 | link | shadow | yes | - | no |
| slack | `slack.send_dm` | 4 | link | shadow | no | send | no |
| finder | `finder.open` | 3 | link (launch) | active | yes | - | docs |
| finder | `finder.go_applications` | 2 | link | shadow | yes | - | no |
| finder | `finder.go_utilities` | 2 | link, keyboard | shadow | yes | - | no |
| finder | `finder.show_sidebar` | 2 | ax | shadow | yes | - | no |
| finder | `finder.hide_sidebar` | 2 | ax | shadow | yes | - | no |
| finder | `finder.new_window`, `new_folder`, `go_back`, `go_forward`, `view_icons`, `view_list`, `view_columns` | 3 or 4 each | keyboard | shadow | yes | - | no (added 2026-12-16) |
| finder | `finder.move_to_trash` | 4 | keyboard | shadow | no | delete | no (always asks: risk label and the gate's risky chord) |
| safari | `safari.open` | 3 | link (launch) | active | yes | - | docs |
| safari | `safari.quit` | 2 | link (quit) | shadow | yes | - | no |
| chrome | `chrome.open` | 3 | link (launch) | active | yes | - | docs |
| chrome | `chrome.quit` | 2 | link (quit) | shadow | yes | - | no |
| chrome | `chrome.open_url` | 2 | keyboard | shadow | yes | - | no |
| mail | `mail.open` | 3 | link (launch) | active | yes | - | docs |
| mail | `mail.quit` | 2 | link (quit) | shadow | yes | - | no |
| mail | `mail.new_message` | 3 | keyboard | shadow | yes | - | no |
| mail | `mail.reply` | 2 | keyboard | shadow | yes | - | no |
| mail | `mail.reply_all` | 2 | keyboard | shadow | yes | - | no |
| mail | `mail.forward` | 2 | keyboard | shadow | yes | - | no |
| system_settings | `system_settings.open` | 3 | link (launch) | active | yes | - | docs |
| system_settings | `system_settings.quit` | 2 | link (quit) | shadow | yes | - | no |
| obsidian | `obsidian.new_note_with_text` | 3 | keyboard (both routes end by typing) | active | yes | - | real trial (3/3 per route, act-recheck2.json) |
| notes | `notes.new_note_with_text` | 3 | keyboard (both routes end by typing) | active | yes | - | real trial (3/3 per route with the map's check, act-recheck3-notes.json; 3 to 5 s time-to-done) |
| calendar | `calendar.open` | 3 | link (launch) | active | yes | - | real trial (3/3) |
| calendar | `calendar.today` | 2 | ax, keyboard | shadow | yes | - | command 3/3 per route; no state check exists; presses now `always` |
| calendar | `calendar.view_day`, `view_week`, `view_month`, `view_year` | 2 each | keyboard, ax | active | yes | - | real trial (3/3 per route, each run started from another view; act-calendar-views-tab.json) |
| obsidian | `obsidian.open_note`, `search_vault`, `command_palette`, `daily_note`, `toggle_left_sidebar`, `toggle_right_sidebar`, `reading_view`, `editing_view`, `new_note`, `new_note_with_body` | 3 or 4 each | keyboard (`new_note` also ax) | shadow | yes | - | no (candidates) |
| notes | `notes.search`, `open_note`, `new_note`, `show_folders`, `hide_folders`, `list_view`, `gallery_view` | 3 or 4 each | keyboard, ax | shadow | yes | - | no (candidates) |
| calendar | `calendar.next`, `previous`, `this_week`, `next_week`, `this_month`, `next_month`, `tomorrow`, `go_to_date`, `search`, `show_calendar_list` | 3 or 4 each | keyboard, ax (`show_calendar_list` ax only) | shadow | yes | - | no (candidates) |
| system_settings | 14 pane routines (`wifi`, `bluetooth`, `network`, `sound`, `displays`, `notifications`, `focus`, `battery`, `keyboard`, `trackpad`, `appearance`, `desktop_dock`, `privacy_security`, `software_update`) | 2 or 3 each | link | shadow | yes | - | no |

## What a human must check live before promoting a shadow routine

Run each one against the real app, with the human's go-ahead, in a mode
that lets you watch it. Promote a routine only when its goal is false
before the run, true after it, and every step's check passed.

1. **Quit routines** (`slack.quit`, `safari.quit`, `chrome.quit`,
   `mail.quit`, `system_settings.quit`): how `MacAx` and the checker read an
   app that is no longer running. Does `!frontmost(app)` evaluate to true,
   or does the snapshot fail with `AppNotFound`?
2. **Slack window title** (`slack.open_channel`, `slack.open_dm`,
   `slack.send_dm`): does the window title contain the channel or person
   name after the documented deep link? For `send_dm`: does focus land in
   the composer, is its value readable, and does a sent message appear as an
   element whose title contains the text?
3. **Finder window titles** (`go_applications`, `go_utilities`): is the
   window title exactly the English folder name? Does
   `open -u file:///Applications/` bring Finder forward? Downloads,
   Documents, Desktop and the home folder are now global generated routines
   (`finder.open_*` in `reflex-store`'s `everyday.rs`), checked by their
   call (folder resolved at run time, Finder in front afterwards).
   The 2026-12-16 Finder routines: Command-N adds a window; the new folder
   reads "untitled folder" in the tree; column view is an AXBrowser and
   list view an AXOutline (the sidebar may be one too, which makes the list
   and icon checks weak); Command-[ and ] go back and forward;
   Command-Delete asks before anything moves.
4. **Finder menu items** (`show_sidebar`, `hide_sidebar`): does `MacAx`
   expose menu bar items in the tree, and does `ax_press` on a closed menu's
   item work?
5. **Chrome address bar** (`chrome.open_url`): is it a `TextField`, is its
   value readable, and does it show the typed address (with or without the
   scheme)?
6. **Mail window titles** (`new_message`, `reply`, `reply_all`,
   `forward`): "New Message", "Re: ..." and "Fwd: ..." on the system
   language in use.
7. **System Settings panes** (fourteen active, goal "System Settings in
   front" only): that each `x-apple.systempreferences:` id opens the right
   pane on the installed macOS (the scheme is undocumented; Wi-Fi, Focus,
   General and Accessibility come from fewer sources), and that the window title is
   the pane name. Check whether "Wi-Fi" is written with a non-breaking
   hyphen (U+2011).
8. **Notes** (already active): time-to-done is 3 to 5 s, because each read
   of its tree takes about 250 to 340 ms. Re-measure after any reflex-ax
   read change.
9. **Calendar** (views already active): the view check is the toolbar
   button `value(role=RadioButton, id=<view>-button) == "1"`, which needs a
   Calendar window; with no window the routine fails instead of opening
   one. `calendar.today` needs a readable "showing today" state first.
10. **Obsidian** (already active): the checks need the English default
   note name "Untitled"; the map spells `frontmost(obsidian)` where the
   trial wrote `frontmost(md.obsidian)`.
11. **Obsidian, Notes and Calendar candidates** (added 2026-12-15): what
   each must prove is in its block's `# unverified:` comment. In common:
   the quick switcher, command palette and search inputs of Obsidian are
   `TextField`s and its editor and inline title are not; Notes and
   Calendar search fields are reached by their shortcuts and an older
   query is replaced, not appended to; hidden sidebars (Notes folders,
   Calendar list) leave the tree; Obsidian's palette runs the intended
   command for the typed words.
12. **Bundle ids** not stated on an Apple page: `com.apple.finder`,
   `com.apple.Safari`, `com.apple.systempreferences` (read
   `CFBundleIdentifier` from each app's `Info.plist`).

## Verification

`crates/reflex-store/tests/bundled_maps.rs` loads this directory with
`Trust::Bundled` and checks the rules above: no fatal issue, at least 20
routines outside the fixture, at least two triggers and one negative each,
mutual opposites, risk and reversibility, no debt on active routines,
every URL template rendering with sample values, real-app UI routines in
shadow with the comment, unique triggers, no trigger that is also its own
routine's negative, no secure target, a goal that parses and a verb from
the frames, a hand-written `<app>.open` (where one exists) being a single
launch, no launch in front of a deep link, `always: true` on every step
that creates a note, and trial evidence for every route of an active
real-app UI routine.

```sh
CARGO_TARGET_DIR=target/maps cargo test -p reflex-store --test bundled_maps
# with the summary table:
CARGO_TARGET_DIR=target/maps cargo test -p reflex-store --test bundled_maps -- --nocapture print_summary_table
```

The fixture routines were also run end to end, every route on its own and
then the whole routine in ladder order, through the real `reflex_act::Executor`
(background mode, `WordGate`, `EventChecker`) against a fresh `FixtureWorld`.
Each run checked:

- the run status;
- the world's state afterwards, read directly from the model;
- that each goal was false before the run and true after it;
- that every risky step raised a confirmation;
- that `fixture.send_message` falls through to the link when the API is
  switched off.

That harness lives outside the repository, because `reflex-store` cannot
depend on `reflex-act` or `fixture-app` without a change to its
`Cargo.toml`. Adding those dev-dependencies would let it move into this
test.

## Known limits of the format

- No "new" or "create" verb frame exists, so the new-note routines use
  `type`, as the trial did.
- The grammar cannot say "a new note", "a new row" or "not running", so
  several goals are the closest true statement and may already hold before
  acting. Each such goal has a comment saying so.
- No "candidate" status: never-run routines are `shadow` like any other.
- No "new"/"create" or "toggle" frames: new notes use `type` or `open`,
  toggles use `show`.
- No "today" value and no "changed since before" predicate, so "go to
  today", "next week" or "today's daily note" cannot check which date
  shows; their goals say only that the right view or window is in front.
- No date slot type: `calendar.go_to_date` takes the date as typed text.
- Trial evidence has no field in the types. It is a structured comment that
  the test reads.
