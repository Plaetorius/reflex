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
- A bare verb asks for the missing slot only.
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

The bench flags are `--verbose` (lists every utterance that was not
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

## Known gaps

- The residue rule is lexical. It sends tier 3 a paraphrase with a
  harmless extra word ("a little", "make it"), and it would let through a
  qualifier that happens to be a trigger word of the same routine.
- Verbs with no shipped frame (scroll, turn on/off, turn up/down, skip,
  set, create, lock, take) tie their routines to no frame.

- The slot text is the normalized (lowercased, number-folded) transcript.
- A negation inside a free-text slot vetoes the whole request.
- "un mute" is vetoed, not mapped to unmute.
- The routes in the catalog have not been tried against real apps.
- The catalog has no `goal`s.
