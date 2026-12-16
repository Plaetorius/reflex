# reflex-match

Tier 1 and tier 2 of Reflex. `Matcher` takes transcript events (partials, the
end-of-utterance signal, the final transcript) and typed requests, and
returns routing `Decision`s. It never executes anything: a decision whose
action is `Fire` goes to the executor, a `Prepare` to whoever owns the
preparation, an `Escalate` to tier 3.

## The rules

**Prepare early, commit late (amendment 2).**

- On a partial the matcher emits only `Prepare` decisions and an `Intended`
  sentence:
  - narrowed candidates;
  - entities resolved to ids;
  - deep links built, not opened;
  - "open the tier 3 connection", with no request content;
  - "launch app X hidden", by bundle id.
- It commits (`Fire`) once, at the first of the end-of-utterance event or
  the key release (`Matcher::on_key_release`). It commits on the route
  `Routine::routes_by_time_to_done()` puts first, named in `Decision::route`.
- An irreversible routine, or a request whose leading verb is an
  irreversible frame, gets no externally effective prepare: no hidden launch
  and no tier 3 connection. It commits only after the final transcript. If
  any clause of a request is irreversible, the whole request waits.
- A request that takes an app away never asks for a hidden launch
  (`takes_app_away`, `EXIT_VERBS`): a quit, close, hide, minimize, exit or
  switch word in the clause; such a verb on the routine or its frame; a
  quit step; a `window.close`, `window.minimize` or `app.hide` call; a goal
  that holds only with the app gone or hidden; switch back. Saying "quit
  chrome" with Chrome closed must not start Chrome.
- Apple system UI helpers (`SYSTEM_HELPERS`: Dock, Mission Control,
  Launchpad, loginwindow, Control Center, Spotlight and others) lose their
  quit, close and hide routines at build: a misheard "close control" never
  quits Mission Control. Their other routines (open Mission Control) stay.
- When the final transcript contradicts a commit, `Correct` names the
  committed routine and, when it is known, the opposite routine to undo it.
  `undo: None` means the caller must tell the user that nothing can undo it
  automatically. When the final agrees with the commit, the result is
  `Confirmed`, and nothing runs twice.
- The `Intended` sentence never shows a slot marked `secure` in its spec.
- `Release` lists apps launched hidden during the utterance that the request
  did not use.
- Every decision carries `request_end_unix_ms`: the end-of-utterance or key
  release time, or the final's time when neither came. It is `None` on
  partials.

**The whole request first.**

- A compound request is split at `and`, `then`, `also`, `and then`,
  `after that` and `and also`, only when every clause then matches.
- A clause is dropped (`Skip`, with the reason) when a later clause's first
  route already produces its effect. For example, `open slack` before a deep
  link into Slack is dropped. A repeated clause is also dropped.
- `Matcher::resolve_intents` returns the ordered plan without events.
- Skipping an intent whose goal already holds is the executor's
  (`reflex-act`): the matcher cannot read the screen.

**Matching scope (plan v2, section 7.4).** A routine is a candidate, at
tier 1, for sound-alikes and on the tier 2 shortlist, only when:

- it is global: a system route (no app, or the `system` app), or an
  app-level routine (a generated open or quit routine, or one whose every
  route only launches or quits its app: `open calendar`, `quit slack`);
- or its app is in front (`Matcher::set_frontmost_app`);
- or the request names its app: the words, the trigger it matched as
  written (`new note in obsidian saying {text}`), a typo the alignment took
  for the app's name, or another clause of the same request (`open slack
  and dm john`).

With no app in front (a typed request from the command line) only the
first and last apply. App-level navigation counts as global too: a routine
with no slot whose every route is one link with no further step (a System
Settings pane, `open sound settings`); a link with a slot (a DM) does not.

**The frontmost app's routes are the specific ones.** When a system route
and a routine of the frontmost app (hand-written or from its menu) match
the same words equally well (same confidence, at least as many literal
words) and the request names no other app, the system route drops out:
"play" with Music in front is Music's Play; with another app or none in
front, the media key. Within the app, hand-written still beats generated.
On a partial the front app's menu routines are no candidates, so a menu
routine the final would prefer holds the system route back: nothing
commits before the final.

**Naming the app** (final or typed only, reversible routines only, never
with a negation or correction): when the words alone give no complete
match, an app name at either end is taken off (`calendar week view`,
`week view calendar`, `week view in/on calendar`) and the rest is matched
among that app's routines, its menu routines included. The name may be
any name the matcher knows, a typo or the start of one, or, on a whole
request, a sound-alike (shown as a correction). Two apps that fit equally
match nothing. A step that only opens an app is dropped when another step
of the request runs a routine of that app, in either order (`week view
and calendar` runs the week view).

**Bare app verbs** (whole final or typed only, an app in front): `quit`,
`quit this`, `quit it`, `quit the app`, `close this app` run the frontmost
app's generated quit routine (the same confirmation as `quit <app>`);
`hide`, `hide it`, `hide this app` its routine with the trigger `hide this
app`. A bare `close` stays a missing object (window or app). With no app
in front, nothing. For a misheard app name after an open or quit verb
(`Tier1::sound_alike`), the frontmost app wins a tie and may be one more
vowel or voicing swap away (`FRONT_SOUND_SLACK`); an exact, prefix or
known word of another app is never overridden. Out of scope, a routine's negatives, opposites and
negations still veto: they make nothing run. The search for an undo
(`Correct`) ignores the scope. "month view" now needs Calendar in front or
named; "turn wifi off" of the catalog needs its `settings` app.

**Self-corrections** (final transcript only, when the words as said
resolve nothing; `Matcher::restart`): a stutter counts once (`quit quit
chrome`); the words after the last `i mean`, `sorry`, `actually`,
`rather`, `no`, `nope` run when they are a complete command said as
written (`open, I mean quit chrome`; `no` only with a pause after it in
the text, `no, open brave`, or a command before it, `open slack no open
brave`: `no open slack` stays a negation); at most three words before
such a command that ends the transcript are dropped when none is a
negation, a question word or a subject pronoun (`okay quick-quit
chrome`). Exact triggers and names only, never a bare app name. The
rewrite is shown as a correction, and a quit, close, hide or risky
routine asks. `NEGATIONS` is unchanged.

**Verb frames.**

- `frames::default_frames()` ships:
  - open, show, switch to, close, quit, search, find, play, pause, type;
  - message, send, reply, delete, pay, post. These are irreversible.

  Each frame has aliases, object types, required slots and a risk class.
- The leading verb selects the frame. The frame then restricts:
  - fuzzy name matching to its object types;
  - the tier 2 shortlist to routines of that frame, or of a frame with the
    same intent that shares an object type (`frames::SHARED_FRAMES`: open,
    show and switch to; close and quit; search and find; message, send and
    reply). "show me my calendar" keeps the `open` routine on the shortlist;
    "close" never brings `open` routines in.
- A frame never lowers risk: a reversible routine said with an irreversible
  verb is treated as irreversible.
- A request that ends with a required slot empty asks for that slot only:
  a verb followed by nothing or only lead-in words (`send a message to`,
  `open the`), or, on a whole final or typed request, a trigger up to its
  last slot (`dm`), when one routine in scope fits and its spec says
  `missing: ask` (`missing: fail` does not match). A frame with no required
  slot (play, pause, new) asks for nothing.
- Candidate names (installed apps, tabs, entities, recent files) come
  through the `CandidateSource` trait. The bench and tests use
  `StaticCandidates`.

**Tier 1.**

- Normalization:
  - lowercase;
  - apostrophes and hyphens folded;
  - number words to digits;
  - disfluencies and leading/trailing fillers stripped.
- Greedy longest trigger match with slots.
- Fuzzy and phonetic matching only on app and entity names, never on verbs.
  `slag` finds Slack and `jon` finds John, while `unmute` can never be taken
  for `mute`, and `un`/`dis` plus X is never X.
- The phonetic key is a full-length Soundex variant with spelling folds
  (`ph`→`f`, silent `kn`/`gn`/`wr`, hard `c`→`k`), combined with an
  optimal-string-alignment edit distance. I chose it over Metaphone because
  it is small, deterministic and easy to explain. Its limits:
  - English spelling only;
  - a hit always scores below an exact match;
  - two candidates within `MatchConfig::ambiguity_margin` are ambiguous and
    produce `Ask`.
- Sound-alike, the last resort, on a final transcript only (and a typed
  request for app names), never on a partial or the end of the utterance:
  - an app name after an open, switch-to, show, close or quit verb
    (`Tier1::sound_alike`): `close slog`, `open d3`;
  - then the whole transcript against whole triggers of active, reversible,
    hand-written routines, as written or as their loose core
    (`Tier1::sound_alike_trigger`): `thay view` is `day view`. Two words or
    more; the verb, the first word of a trigger, function words and words
    without a vowel must be said as written; no negation, correction or
    app name.
  - Keys are compared with `phonetic::sound_distance` (0.5 per vowel or
    voiced/voiceless swap; any other consonant change never matches, so
    `black` is never `slack`) within `phonetic::sound_tolerance`; exactly one
    candidate, every other at least `SOUND_MARGIN` further. The decision
    carries the correction ("heard X, doing Y"); a quit asks for
    confirmation.
  - Corpus of invented mishearings (made up to exercise the sound rules,
    not taken from anyone's speech): `data/misheard.jsonl`, one
    `{"heard", "meant"}` per line (`meant` null: nothing may fire), exposed
    as `bench::MISHEARD` and read with `bench::parse_misheard`. Its
    matcher's installed apps (a generic list of common apps):
    `data/misheard_apps.json`, as
    `bench::MISHEARD_APPS`, read with `bench::parse_misheard_apps`. The test
    `tests/misheard.rs` runs it
    (`cargo test -p reflex-match --test misheard -- --nocapture` prints the
    table).
- Slot values taken literally (resolve `literal` or `decide`, any type but
  a number) keep the user's characters: matching captures normalized words,
  and the decision carries the span of the transcript they came from
  (`normalize::literal_span`), so `google rust & co` searches `rust & co`.
  Glued punctuation stays (`c++`, `50%`, `#rust`), trailing sentence
  punctuation, disfluencies and control or invisible characters go.
- Menu routines (id `menu.`, source app map, valid for an app, the scanned
  ones and the standard window commands alike, whatever their risk) match
  on the final only, and only when the request names their app or their
  app is frontmost. Their sentence is their command (`Reload page in
  Brave Browser`), never `Open <App>`.
- Negation words, negative examples and opposites veto a match. The veto is
  explained in `Decision::explanation`.
- Entity slots resolve through the Store's entity cache, by the slot spec's
  `Resolve`/`Missing` rules. A fuzzy or phonetic hit lowers the match's
  confidence. For an irreversible routine or frame, a name heard only
  approximately is never acted on: the result is `Ask` with that one
  candidate ("Send to John?"), whatever the scores.
- Tier 1 writes nothing to the cache. Whoever confirms a name (the user
  answering an `Ask`, an app API) records it with its `ResolvedBy`.
- Only `active` routines act. A `shadow` or `demoted` routine that would
  have fired is listed in `Decision::would_have_fired`.

**Tier 2.**

- `reflex_decide::Shortlist` ranks routines and the `DecisionModel` answers
  `intent_question`. The routine's `Thresholds` then decide:
  - at or above `accept`, fire;
  - below `escalate`, tier 3;
  - in between, tier 3 starts in parallel with a `confirm_question`. The
    first confident answer wins, and the loser's `CancelToken` is cancelled.
    `Decision::race` reports both.
- Answers are read strictly (`reflex_decide::read_intent`, `read_slot`,
  `read_confirm`): an offered option, no tie for first, a valid answer
  (probabilities summing to one). Anything else abstains, and an
  abstention goes to tier 3. The thresholds above apply on top.
- Screen text (`Matcher::set_screen_tree`, read only with a decision model
  set): the front window through `reflex_decide::screen_text` (secure
  values cleared, secrets redacted, at most `SCREEN_NODES` nodes). It is
  untrusted, so it goes into intent questions only, never slot or
  confirmation questions; it can only narrow among the routines the
  request shortlisted; a risky pick (`Matcher::risky`: irreversible, a
  close, quit or hide, or a step with a risk) made with it is put again
  without it, so the outcome for a risky routine is the screen-free one.
  It is dropped when the request ends (the final or a typed request) and
  never logged (`Debug` shows only whether it is set).
- A deterministic guard vetoes the tier 2 pick, whatever the model says,
  when the request:
  - has a negation that is not part of a trigger;
  - matches an opposite;
  - starts like a negative example;
  - names an app other than the routine's.
- **Residue rule** (`MatchConfig::residue_rule`, on by default). After the
  guard, the request's content words must be accounted for by the routine:
  a literal word of any of its triggers (or one phonetically close), its
  app, its frame's aliases, the words a slot was found in, or a function
  word (`normalize::FUNCTION_WORDS`). A paraphrase swaps words, so the
  unexplained words are offset by the trigger words the request leaves out
  (for the closest trigger). Anything left over ("for an hour", "forever",
  "in five minutes", "and write to john") means the routine does not cover
  the request, and the whole request goes to tier 3.
- **Entity slots on a paraphrase.** `EntityResolver::find_in` returns
  scored spans: exact names first, then longer, then higher scores, with
  overlapping spans dropped. When different spans name different entities,
  the slot is ambiguous and asked, never filled with the first. The
  decision's confidence is the minimum of the model's probability and every
  entity's name score. I chose the minimum over the product because the model
  read the same words the name came from, so the two are not independent.
  The product would also turn two signals that each clear `accept` (0.9 and
  0.9) into a refusal (0.81). A name scoring below `accept`, or heard only
  approximately for an irreversible routine, is asked with that candidate.

**Tier 3** is behind the `Escalator` trait. This crate makes no network
call. `reflex-plan`'s `Planner` is not used directly, because it needs an
`Observer` and a feedback callback, which is executor work. An adapter
belongs to whoever wires the executor.

Time comes from the events for tier 1 and from an injected `Clock` after a
model call. `FixedClock` makes tests deterministic.

## Running

```sh
CARGO_TARGET_DIR=target/reflex-match cargo test -p reflex-match
CARGO_TARGET_DIR=target/reflex-match cargo clippy -p reflex-match --all-targets -- -D warnings
cargo fmt -p reflex-match -- --check
CARGO_TARGET_DIR=target/reflex-match cargo run --release -p reflex-match --bin reflex-match-bench
```

The bench flags are `--front-expected` (puts the expected routine's app in
front for each utterance; without it no app is in front, as for a typed
request), `--verbose` (lists every utterance that was not
correct), `--no-decider` (tier 1 only), `--no-frames`, `--copies N` (adds N
renamed copies of every routine, for latency only) and `--json PATH`.

## Data

- `data/routines.json`: 40 routines. The first 18 are copied from
  `reflex-decide/data/routines.json` (the catalog's `note` says so), with
  `verb` fields and real routes added. Two of them are shadow routines.
  - Every routine has a `verb`.
  - 31 have a `goal`. Where `maps/*.yaml` has the same routine, the verb
    and goal are the map's (9 routines, listed in the note). The other
    goals are hand-written guesses at the accessibility state, unchecked
    against the apps.
  - Nine relative actions (scroll, a volume step, the next song, a new or
    closed tab, a new note, a screenshot) have no goal, because none
    exists. A goal that already holds makes a routine do nothing, and these
    have no end state that holds before they run.
- `data/entities.json`: 23 cached entities. They include two Slack
  contacts both named "Jack", to exercise ambiguity.
- `data/utterances.jsonl`: 272 labeled utterances, with these tags:

  | Tag | Meaning |
  |---|---|
  | exact | a trigger as written |
  | filler | a trigger with filler words |
  | fuzzy | a misheard name |
  | negation | a negated trigger |
  | opposite | the opposite of a trigger |
  | near_miss | close to a trigger but meaning something else |
  | diverge | starts like a trigger, then means something else |
  | paraphrase | the same request in other words |
  | none | no routine applies |
  | shadow | a shadow routine's trigger |
  | ambiguous | names more than one candidate |
- `data/two_clause.jsonl`: 30 two-clause requests with synthetic word
  timings (120 ms + 60 ms per letter per word, end of utterance 250 ms after
  the last word).

**These numbers come from a hand-written set. They are not evidence about
real use.** I wrote the utterances knowing the triggers. H2 proper needs the
human's logged requests.

## Measured

All rows below come from this command, run on the development Mac:

```sh
CARGO_TARGET_DIR=target/reflex-match cargo run --release -p reflex-match --bin reflex-match-bench
```

Latencies are wall-clock times of `Matcher::on_event` in a release build,
and they vary between runs.

**Matching scope (section 7.4), measured 2026-12-16.** The table below
predates the scope and matches today's run with `--front-expected`: 92.6%
(252/272), wrong-routine 0/272, shadow logged 3/5 (shadow lines expect no
routine, so no app is put in front for them). With no app in front (the
default run): accuracy 71.3% (194/272), wrong-routine 0/272, tier 1 hit
52.5% (94/179), H13 prepare-then-commit 24/30 correct plans (six requests
use app routines without naming the app). The misheard corpus (then real
mishearings, since replaced by invented ones): 0 wrong in both runs.

Measured again 2026-12-16 after the front-app rule and the app qualifier:
`--front-expected` 92.6% (252/272), wrong-routine 0/272, tier 1 hit 79.9%
(143/179); no app in front 71.3% (194/272), wrong-routine 0/272, pipeline
per final p50 60.0 us, p95 169.8 us (was p50 33.1 us: the qualifier pass
runs on finals that match nothing). Of the 58 utterances that fail only
without their app in front, 38 fire their routine at tier 1 with the app
named (`<text> in <app>` or `<app> <text>`); the other 20 are irreversible
(DM, email: no app qualifier), paraphrases or ambiguous names.

**Misheard corpus, invented, measured 2026-12-16.** 38 lines: 23 mean a
routine, 15 must match nothing. With Calendar in front: 8 right, 30
nothing, 0 wrong. With nothing in front: 7 right, 31 nothing, 0 wrong.
The lines were written to exercise the rules, so these counts say the
rules hold on them, not how often real speech is recovered.

**H2 results.** The tier 2 model is `FakeDecider` (keyword heuristic) with a
`HashEmbedder` shortlist. The second column is the same run with
`--no-residue`.

| Metric | Default | `--no-residue` |
|---|---|---|
| Tier 1 hit rate | 76.5% (137/179) | 76.5% (137/179) |
| Tier 2 hit rate (FakeDecider) | 11.2% (20/179) | 13.4% (24/179) |
| Wrong-routine rate (H2; claim < 1%, kill > 3%) | 0.0% (0/272) | 1.5% (4/272) |
| Wrong fire on negation | 0.0% (0/35) | 0.0% (0/35) |
| Wrong fire on opposite | 0.0% (0/20) | 0.0% (0/20) |
| None-correct rate | 100.0% (93/93) | 95.7% (89/93) |
| Accuracy | 91.9% (250/272) | 91.9% (250/272) |
| Slots correct (on fires) | 100.0% (27/27) | 100.0% (27/27) |
| Shadow logged | 100.0% (5/5) | 100.0% (5/5) |
| Tier 1 latency per partial | p50 3.4 µs, p95 13.1 µs (1284 calls) | |
| Pipeline latency per final | p50 5.4 µs, p95 73.9 µs (272 calls) | |

The residue rule removes the four wrong fires ("mute the sound for an
hour", "close slack forever", "lock the screen in five minutes", "open mail
and write to john"). It costs four tier 2 hits, whose extra words it cannot
tell from a change of meaning: "scroll down to the bottom of the page",
"turn the volume up a little", "make it louder" and "search for rust
tutorials on the web". Those go to tier 3 instead.

With `--no-decider`: wrong-routine 0.0% (0/272), accuracy 87.1%, tier 1 hit
80.4% (144/179). "Hit" means the matcher settled on the expected routine: it
fired it or asked for one of its slots. Without a decider, more
ambiguous-entity cases stay at tier 1 as `Ask`.

**Tier 2 shortlist, with and without the verb-frame restriction.** The model
is FakeDecider, so this measures the shortlist, not a model.

| Set | Restricted (shared frames) | Unrestricted |
|---|---|---|
| All labeled | 76.0% (136/179) | 74.3% (133/179) |
| Paraphrase | 52.0% (13/25) | 48.0% (12/25) |

Before the shared frames, the restriction was 72.1% (129/179) and 44.0%
(11/25): a paraphrase verb ("show me my calendar") selected another frame
than the routine's (`open`).

**H13 policy simulation.** This is a simulation with assumed costs, not a
measurement. No app ran. The assumed costs are:

- cold launch 1500 ms;
- bring forward 150 ms;
- deep link 300 ms;
- API call 150 ms;
- UI step 200 ms;
- final transcript 300 ms after the end of utterance.

Time-to-done is counted from the end of the utterance. A hidden launch that
was prepared during speech makes the app ready earlier.

| Policy | Median time-to-done | Correct plans | Steps run |
|---|---|---|---|
| prepare-then-commit | 350 ms | 30/30 | 47 |
| act-on-first-match | 160 ms | 16/30 | 81 |
| wait-then-start | 2000 ms | 30/30 | 47 |

act-on-first-match is faster because it starts mid-utterance. It is wrong
on 14 of 30 requests: it runs steps that the second clause makes redundant,
or that it later has to undo.

## Vocabulary correction (D35)

`reflex_match::vocab` corrects final transcripts against known terms. It
is pure and synchronous: terms come in as data and corrections go out as
data. It does no I/O, uses no store, no model and no network.

**Entry point for the app.** Send every final transcript to
`Matcher::on_event` (a `TranscriptUpdate::Final`) on a matcher built with
`Matcher::with_correction`. The matcher then does three things:

- It recognises control requests first.
- It corrects the transcript, then matches the corrected text.
- It attaches the `Corrected` result and `confirm_correction` to every
  decision it returns for that transcript.

There is no other path from a final transcript to a decision. The app must
not rewrite the text itself. `Matcher::correct` only previews the correction
for the overlay. Typed requests are not corrected.

**Spoken forms.** `spoken_forms` returns at most 8 forms per term. It splits
the canonical name at:

- separators;
- case changes;
- letter and digit boundaries;
- spoken symbols.

Acronyms and runs without a vowel are spelled out, numbers are also given as
words, and the joined form comes last. Examples: `NextJS` gives `next j s`,
`next js` and `nextjs`; `k8s` gives `k eight s`, `k 8 s` and `k8s`.

**Correction order.**

1. Aliases at or above `alias_threshold` (0.6), longest first, whole words
   only.
2. Spans of 1 to 3 words, compared with the spoken forms by phonetic key and
   by spelling. The phonetic key and the edit distance are this crate's own
   (`phonetic.rs`), so there is no new dependency.
3. Exact spoken forms, up to the longest form's word count, so `g r p c` is
   found.

A replacement needs a score of at least `threshold` (0.8). Terms on screen,
in the project or used in the last 7 days get +0.02 each, at most +0.04.
That boost only ranks candidates and breaks ties; it never lifts a score
over the threshold. Two different terms that rank within 0.01 of each other
are a tie, and the span is left alone.

**Protected words.** These are never replaced:

- function words and negations;
- the verbs of the verb frames;
- every literal word of the matcher's triggers, negative examples and
  opposites, with plural and singular, so "open notes" is never rewritten.

`exact_forms_may_hold_trigger_words` (off by default) lets an exact
multi-word spoken form such as `type script` or `post man` contain a trigger
word.

**Objects of an irreversible verb.** These are the words after send,
delete, pay, post, message or reply:

- An on-screen term never replaces them. On-screen text can be planted by a
  web page or a message.
- No context boost applies.
- Only an alias at or above 0.9, or an exact spoken form, may replace them.
- Every replacement there is listed in `Corrected::confirm`. A decision made
  on such a transcript has `confirm_correction` set, so the app must confirm
  whatever the gate says.
- If a correction writes an irreversible verb into the text, every
  correction is flagged.

**Learning.** The caller persists what these functions return:

- `learn_from_success`: confirmed sound or spelling matches, starting at
  0.7.
- `learn_from_user_correction`: starts at 0.9.
- `reinforce`: +0.05 per success, up to 0.99.
- `undo`: -0.25 per undo. An undone sound match is stored at 0.2, which
  stops the rules from proposing that term for that heard text again.

When one heard string is an alias of two terms, the higher confidence wins,
then the origin (user correction, then hand-written, then confirmed match),
then the more recently used term. With all of those equal, neither alias
applies.

**On screen.** `terms_on_screen` reads the titles, labels and static text of
the frontmost window:

- It never reads the value of a field, and nothing inside a secure element.
- Identifiers come first, then proper nouns.
- It returns at most 200 terms of at most 40 characters each.
- `refresh_on_screen` never drops a term because a partial tree lacks it.

**"Undo that"** and close phrasings (English only) produce
`Action::Control(ControlRequest::UndoCorrection)`. That is never a routine,
and the matcher executes nothing.

### Measured

Command:

```sh
CARGO_TARGET_DIR=target/reflex-match cargo run --release -p reflex-match --bin reflex-correct-bench [-- --relaxed | --verbose]
```

**The set is author-written, not real transcripts:**

- `data/corrections.jsonl`: 161 requests with one planted realistic
  mishearing each, and 66 clean requests.
- `data/terms.json`: 81 terms.
- The 2,000-term vocabulary adds deterministic made-up names.

| Vocabulary | TER before | TER after | Wrong term written | False corrections (clean) | `correct` p50 / p95 |
|---|---|---|---|---|---|
| 81 terms | 98.8% (159/161) | 45.3% (73/161) | 0/161 | 0.0% (0/66) | 3.8 / 10.4 µs |
| 2,000 terms | 98.8% (159/161) | 45.3% (73/161) | 0/161 | 1.5% (1/66) | 22.4 / 127.2 µs |
| 2,000 terms, `--relaxed` | 98.8% | 39.1% (63/161) | 0/161 | 1.5% (1/66) | 21.0 / 119.3 µs |

The target for `correct` was p95 under 2 ms with 2,000 terms; the measured
p95 is 127.2 µs. Building the index for 2,000 terms took 5.0 ms.

What the misses are:

- Names after an irreversible verb ("send the report to wah keen") are now
  left alone by design.
- Some spans contain a protected word: "post gress", "red is", "eng on
  call".
- Some mishearings are too far from the term: "slag", "cooper netties",
  "gyra".

The one false correction ("drive" became a made-up `DriVel`) is a one-edit
spelling match at exactly the threshold.

## Known gaps

- The residue rule is lexical. It sends tier 3 a paraphrase with a
  harmless extra word ("a little", "make it"), and it would let through a
  qualifier that happens to be a trigger word of the same routine.
- Verbs with no shipped frame (scroll, turn on/off, turn up/down, skip,
  set, create, lock, take) tie their routines to no frame.

- A literal slot value that a correction or a sound-alike changed cannot
  be found back in the transcript, so it stays normalized.
- A negation inside a free-text slot vetoes the whole request.
- "un mute" is vetoed, not mapped to unmute.
- The routes in the catalog have not been tried against real apps.
- The catalog has no `goal`s.
