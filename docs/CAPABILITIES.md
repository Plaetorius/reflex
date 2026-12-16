# Capabilities: Freefall, Skydive and Reflex

This is a checklist of what Freefall and OpenAI Skydive can do, set against Reflex, so that it can be used as a roadmap. Written 2026-12-16.

## Sources and how far to trust them

**Freefall.** MIT licence, github.com/walidboulanouar/freefall, commit `9f629e494186bab87a19731037c3d03981a15d91` (2026-12-16).
- The source was read only; nothing was built or run.
- Paths in the Freefall column are relative to that repository.
- "README only" marks a claim with no code behind it.
- Every Freefall latency figure comes from runs on simulated models (`BENCHMARKS.md`: stand-in speech-to-text 300 ms, model 1,200 ms to first token).
- `src/freefall/tested_models.json` lists no model as having passed its benchmark.

**Skydive.** OpenAI, announced 2026-12-14. It is a feature of the ChatGPT Mac app and has no API. Sources:
- [L] https://openai.com/index/meet-skydive/ (launch post)
- [H] https://help.openai.com/en/articles/20001745-using-skydive-on-your-mac (help article)
- [S] https://deploymentsafety.openai.com/gpt-6-1-terra/skydive (system card appendix)
- [M] https://www.macstories.net/stories/openais-skydive-redefines-computer-use-again/ (third-party, based on a demo)
- [D] https://decrypt.co/385095/openai-skydive-chatgpt-control-your-computer-real-time (third-party)

How much is known:
- What it does, the speed ratios, safety recall and pricing are official.
- Every number comes from OpenAI; none has been checked independently.
- How it finds things on screen, its frame rate, multi-monitor support and how it handles ambiguity are **not published**.
- "unknown" in the Skydive column means not found in these sources.

**Reflex.** The column was checked by searching the code in this repository. "Behind a switch" means built but off by default. Some D55 work is not committed yet (`crates/reflex-app/src/locate.rs`, `YarnCircle.swift`).

**Rules column.**
- **fits**: works on the local fast path, keeps the safety gate free of models, and sends nothing off the machine unless the user switched it on.
- **switch**: fits only if off by default and enabled by the user.
- **conflicts**: goes against one of those rules.

---

## Locating and pointing at an element

This section answers the question: "Draw around my next meeting in my calendar". How does each product turn words into a place on screen, mark it, and fail safely?

### Freefall

**Finding the element.** Freefall has two routes.

1. **Planner and Guide mode (cloud model).**
   - Each turn the model gets one JPEG frame, with its long edge capped at 1280 px (`app/Sources/FreefallCore/Mapping.swift` `frameSize`).
   - Only when the session is bound to one app (Private mode) does it also get an accessibility table. The table holds at most 150 elements (`src/freefall/elements.py` `MAX_ELEMENTS`). Each line looks like `#2 button "Search" @734,144`, where the point is the element's centre.
   - Elements whose centre lies outside the frame are dropped.
   - The model answers with text lines: `point #N "label"`, `box #N`, `circle X Y R`, `arrow …`, `step K #N` (`src/freefall/brain/prompt.py` `GUIDE_PROMPT`, `DRAW_SECTION`).
   - The prompt tells it: "Point at the centre of the target. Never guess coordinates outside the screenshot. If what the user asks about is not on screen, say so … and say where to look."
   - A `point X Y` that falls inside a table element is rewritten to `point #N`, using the smallest element that contains it (`src/freefall/brain/loop.py` `_snap`). The client then uses the element's live frame instead of the model's pixel guess.
2. **Live mode `find(target)`.** A three-tier resolver (`src/freefall/live/resolve.py`):
   - **Tier 1, no model.** A fuzzy match on the accessibility tree.
     - Words are lowercased, a plural "s" is stripped, and stop words are removed.
     - Role words narrow the role: field/box/input/bar mean text roles; button, link, checkbox, tab and menu mean their own roles.
     - Ordinals "first" to "tenth" and "last" are understood.
     - Score = share of target words found, +0.3 if the role fits, ×0.5 if it does not, ×0.8 for static text, ×0.6 for non-interactive elements. The threshold is 0.5.
     - On a tie, an element in an open menu, popover, sheet or dialog wins, then the one higher on screen.
     - An ordinal counts within the most common role, in reading order (y rounded to 8 px, then x).
     - The tree is read again every 0.25 s for up to 0.6 s in Live mode (1.5 s by default), because the element may be about to appear.
   - **Tier 2, text only.** A choice question goes to the configured decider: up to 40 elements in reading order, plus "none of these". It gives up after 6 s and rejects an answer with p < 0.4.
   - **Tier 3, vision.** A grounding model looks at the newest frame. Prompt: "Click the center of: {target}. Reply with exactly one line `click X Y` … or `say "not found"`."
     - The model can be Gemini computer use, any provider that accepts images, or a local MLX or LM Studio server.
     - It gives up after 15 s.
   - There is no OCR anywhere.

**Calibration** (`src/freefall/commands.py`, `app/Sources/FreefallCore/Mapping.swift`, `app/Sources/FreefallClient/Displays.swift`):
- **Coordinates.** Models write frame pixels, or "norm1000" for Gemini and Qwen3-VL. `grid_to_px` computes `int(v/1000*size)`, clamped to the frame.
- **Frame to screen.** `gx = display.x + (x + 0.5) * widthPt / shotW`, and the same for y. The result is in points, never backing pixels.
- **Retina.** The scale is `mode.pixelWidth / mode.width`.
- **Several displays.** Quartz global points, origin at the main display's top-left, y down. Each display's origin comes from `CGDisplayBounds` and can be negative.
- **To AppKit.** `y' = mainHeight - y`.
- **Capture.** One display per session: the one under the pointer when the session starts.

**Drawing and pointing:**
- **Companion flight.** The companion ("Drop") flies on a quadratic Bézier that arcs upward.
  - Lift = `min(d*0.22, 110)` pt.
  - Duration = `clamp(d/900, 0.55, 1.2)` s, with ease-in-out cubic.
  - A 12-sample trail, and a tilt of at most 40° (`UI/Flight.swift`, `UI/Theme.swift`).
- **Shapes on an element** (`FreefallCore/DrawGeometry.swift` `placeOnElement`):
  - box = frame + 4 pt;
  - ellipse = frame + 10 × 8 pt;
  - circle radius = half the diagonal + 4.
  - For a wide calendar event, the circle comes out very large.
- **Timing.**
  - A shape draws itself in over 0.45 s and stays 6 s (`Draw.swift` `life`).
  - It fades in over 0.15 s and out over 0.8 s.
  - `keep` makes it stay until erased.
  - At most 24 drawings on screen, 8 of them kept.
- **Following.** A drawing on `#N` follows its element: the frame is read again 8 times a second, and the drawing is removed when the element or its window goes away (`UI/DrawOverlay.swift` `track`, `apply`).
- **Dismissing.** A click on the drawing, or the X that appears on hover.

**Ambiguity, off-screen targets and errors:**
- **Ambiguity.** It never asks the user which one was meant. Tier 1 takes the best match and tier 2 asks a model.
- **Not found.** A miss says "could not find X on screen".
- **Off screen.** Elements outside the frame are dropped, and Freefall never scrolls to bring a target into view.
- **Zooming.** The planner can `inspect X Y W H` to get a zoomed view of a region on the next turn.
- **Stale targets.** Before acting on `#N`, the client reads the element again and refuses with `stale_target` if it changed.

**Latency:**
- Tier 1: the docstring says "a few ms"; there is no benchmark.
- No committed measurement exists for find or point.
- The README gives 0.95 s per step for the separate Dexter pointer on an M1 Pro, with no data file behind it.

### Skydive

**Documented:**
- It streams "a live video feed of the entire desktop" [L].
- Screen Recording permission is needed "so Skydive can see what's on your screen and find the controls in your apps" [H].
- It "can point to the switch on your screen" [H] and "circle where on the screen you should click" [L], with text, drawings and annotations on an overlay [L].
- Drawings are cleared by asking, or with the X at the drawing's upper-left on hover [H].
- Action speed can be set to Deliberate, Balanced or Fast [H].
- It can start before you finish speaking [H].

**Unknown:**
- whether it reads the accessibility tree or uses OCR;
- its coordinate space;
- its frame rate and resolution;
- whether it handles several displays;
- what it does when the request is ambiguous or the target is off screen;
- how long drawings stay.

**Unverified:** that overlay colours can be customised. Only a secondary summary says so; [H] does not.

**Inference, not documented:** locating is most likely done by the cloud model reading the video.

### Reflex today

The code is uncommitted and not yet called from `session.rs`.
- **Finding** (`crates/reflex-app/src/locate.rs`):
  - It uses the accessibility tree only, with no model and no network call.
  - It parses English and French and understands ordinals.
  - "Next meeting" is the event with the earliest start at or after now (`next_event`).
  - When several elements match equally, it lists up to 5 labels to ask about.
  - Menus and the menu bar are never returned (D50), and a password field's value is never read.
- **Frames:**
  - They are accessibility global points, read when the loop is drawn and never stored (`crates/reflex-ax/src/frame.rs`).
  - So no screenshot scaling or Retina mapping is needed.
- **The loop** (`crates/reflex-app/swift/Sources/ReflexShellCore/YarnCircle.swift`):
  - It is a rounded rectangle with margin 7, at least 36 pt across, kept 14 pt inside the screen.
  - It draws in 0.8 s and fades out in 0.3 s.
  - The Settings preview holds it for 3,000 ms.
- **Gap found:**
  - Only zero-size elements are dropped.
  - A row scrolled out of its scroll area keeps a non-zero frame.
  - `ScreenSpace.clamp` (`GhostCursor.swift`) would then put the loop at the edge of the screen, in the wrong place.

### Recommendation for Reflex's version

**Copy, all local:**
1. **Visibility check.** Intersect the element's frame with its scroll-area and window ancestors and with the display. If the element is not visible, say so ("it is in Calendar, scrolled out of view") instead of drawing.
2. **Short re-read before "not found".** Read the tree again every 0.25 s for up to about 1 s, for apps that are still loading.
3. **On-top preference.** On a tie, prefer the element in a sheet, dialog or popover. Menus stay excluded (D50).
4. **Follow the element.** While the loop is held, read the frame about 8 times a second. Fade the loop out if the element goes away or leaves the screen.
5. **Hold time.** About 6 s, or until the next request or Esc. Freefall uses 6 s; Reflex's preview uses 3 s.
6. **Cross-check the ranking.** Compare `locate.rs` against Freefall's role-word table and its "+0.3 when the role fits" weighting.
7. **Keep asking on ambiguity.** It is safer than Freefall's silent best guess.

**Behind a switch that is off, and only with the human's go-ahead:**
- **Tier 2: a text-only choice over the numbered element list.** Element labels leave the machine unless a local model (Reflex's tier 2) answers it.
- **Tier 3: a vision grounder,** for targets with no accessibility node (canvases, some web content). Offer a local MLX or LM Studio server first. If it is adopted:
  - copy Freefall's calibration exactly (long edge 1280; `(x+0.5)*widthPt/shotW + origin`; norm1000 for Gemini and Qwen3-VL; one display per frame);
  - then snap the returned point to the smallest accessibility element that contains it, and draw around that element's exact frame.

**Already ahead:** neither product has a local parser for "next meeting". Reflex's `next_event` is ahead of both.

---

## Capability table

Key:
- **FF** = Freefall. Its paths are relative to the Freefall repo.
- **Sky** = Skydive. Letters in brackets are the sources listed at the top.
- **Reflex**: paths are relative to this repo.
- **Rules**: fits / switch / conflicts, as defined at the top.

### Input

| # | Capability | FF | Sky | Reflex today | What it would take | Rules |
|---|---|---|---|---|---|---|
| 1 | Push-to-talk key | yes, ⌃Space (`app/Sources/FreefallCore/Shortcuts.swift`) | yes, ⌃Space [H] | done, Right Option (`swift/Sources/ReflexShell/TalkKeyMonitor.swift`) | – | fits |
| 2 | Typed request box | yes (`FreefallCore/CommandBox.swift`) | yes; ⌘D switches between voice and typing [H] | done (`swift/Sources/ReflexShell/TypePanel.swift`, D36) | – | fits |
| 3 | Acts before speech ends | partial: CLI `--voice` and Live only (`audio/voice.py`) | yes [L][H] | not built; acts on key release | feed streaming partials to tier 1, commit only on a clear match | fits |
| 4 | New instruction mid-task (barge-in) | Live mode (`live/agent.py`) | yes [L] | not built | cancel and replan on a new press | fits |
| 5 | Always-on voice and screen session | partial preview: Gemini Live, OpenAI Realtime untested (`live/*.py`) | yes, the core product [L] | partial: provider-neutral realtime layer, no provider adapter (`crates/reflex-plan/src/realtime_wire.rs`) | adapter, keys, screen capture | conflicts by default; switch |
| 6 | Wake word | no | no (not documented) | not built | local keyword model | fits; low value |
| 7 | MCP server for other agents | yes (`src/freefall/mcp/__init__.py`) | no | not built | stdio server over `reflex serve` | fits |
| 8 | Call MCP tools, AppleScript or App Intents as actions | no | unknown | partial: `call` route plus `CallHandler` trait, only system calls built (`crates/reflex-act/src/mac/input.rs`) | handlers per app | fits |
| 9 | Command-line runner | yes, `freefall run`, `freefall-client` | no | done, `reflex run` (`crates/reflex-app/src/cli.rs`) | – | fits |

### Speech

| # | Capability | FF | Sky | Reflex today | What it would take | Rules |
|---|---|---|---|---|---|---|
| 10 | Local speech-to-text | yes: Parakeet, Canary, Whisper (`audio/local_speech.py`) | no; audio goes to the model [L] | done: Parakeet EOU + TDT on CoreML (`crates/reflex-voice`, `scripts/download-models.sh`) | – | fits |
| 11 | Cloud speech-to-text | yes: OpenAI, Groq, Gemini, DeepSeek (`audio/stt.py`) | yes, inside the model [L] | not built | – | conflicts; skip |
| 12 | Hands-free voice activity detection and endpointing | yes, energy VAD (`audio/vad.py`) | implied, unknown | partial: end-of-utterance model used with push-to-talk (`crates/reflex-voice/src/lib.rs`) | – | fits |
| 13 | Prefers known command phrases | no | unknown | done (D44) | – | fits |
| 14 | Spoken replies | yes: AVSpeech or OpenAI TTS (`FreefallClient/Speech.swift`) | yes [L] | done, local (`swift/Sources/ReflexShell/ReplyVoice.swift`) | – | fits |
| 15 | Languages | speech-to-text language hint; risk words in 11 languages (`decide/local.py`) | unknown | partial: English and French in the gate and locate; speech models are English (`parakeet-tdt-0.6b-v2`) | multilingual local speech model | fits |
| 16 | Microphone choice and mute | yes (`FreefallClient/Companion.swift`) | mute [H] | partial: microphone test window (`MicTestWindow.swift`); no device picker found | device picker | fits |

### Deciding and planning

| # | Capability | FF | Sky | Reflex today | What it would take | Rules |
|---|---|---|---|---|---|---|
| 17 | Commands with no model | yes, instant commands (`instant.py`) | no | done, tier 1 routines (`crates/reflex-match`) | – | fits |
| 18 | Small local chooser model | offline heuristic only (`decide/local.py`) | no | behind a switch, off (`crates/reflex-decide`, D54) | model choice | fits |
| 19 | Cloud text planner | yes, 12 providers (`providers/`) | n/a | done: Claude, used only on a miss, spend caps (`crates/reflex-plan/src/anthropic`) | real-app trees need a go-ahead | switch |
| 20 | Several providers or a local model server | yes: OpenRouter, Ollama, LM Studio, vLLM… | no, GPT-6.1 Terra only [M] | partial: Anthropic only; provider-neutral trait (D3) | OpenAI-compatible adapter, including local servers | fits for local; switch for cloud |
| 21 | Use a ChatGPT plan through the Codex CLI | yes (`providers/chatgpt.py`) | n/a | not built | human's account | switch |
| 22 | Screenshot sent to a vision planner each turn | yes, 1 frame per turn (`brain/prompt.py`) | yes, continuous video [L] | behind a switch: refuses unless `allow_frames`; no macOS capture source (`crates/reflex-plan/src/realtime.rs`) | ScreenCaptureKit source | switch |
| 23 | Computer-use model adapter | Gemini computer use (`providers/gemini_computer_use.py`) | own model [L] | not built | adapter | switch |
| 24 | Replan when the screen changes unexpectedly | yes (`brain/loop.py` `_replan_watch`) | implied | partial: step loop with feedback and checks (`crates/reflex-plan`) | – | fits |
| 25 | Step checked without a model | partial: `step_done` asks the decider | unknown | done: postconditions on the accessibility tree (`crates/reflex-ax/src/checker.rs`) | – | fits |
| 26 | Solved once, then no model next time | no (routines unreachable) | no | done behind `learn.enabled` (`crates/reflex-learn`, D38) | – | fits |
| 27 | Custom instructions or per-app notes | yes, app notes (`app_notes.py`) | yes, custom instructions [H] | not built | a notes field added to the planner prompt only | fits |
| 28 | Memory of preferences and recent tasks | yes (`FreefallCore/Memory.swift`) | not documented | partial: history and learned phrases only | preference store | fits |
| 29 | Screen text treated as untrusted in prompts | yes (`brain/prompt.py`) | evaluation "being updated" [S] | done (`crates/reflex-plan/src/prompt.rs` "UNTRUSTED DATA") | – | fits |

### Actions

| # | Capability | FF | Sky | Reflex today | What it would take | Rules |
|---|---|---|---|---|---|---|
| 30 | Press an element through accessibility | yes, `press #N` (`FreefallClient/Executor.swift`) | unknown | done, `AxPress`/`AxFocus`/`AxSet` (`crates/reflex-types/src/routine.rs`) | – | fits |
| 31 | Click at coordinates | yes | yes [L] | behind a switch, off (`crates/reflex-act/src/pixel.rs`, D30) | – | fits |
| 32 | Right, double or middle click | yes (`commands.py`) | unknown | not built | add to the pixel route | fits |
| 33 | Type text | yes, up to 2,000 chars | yes [L] | done (`crates/reflex-act/src/mac/input.rs`) | – | fits |
| 34 | Key chords through the keyboard layout | yes (`FreefallClient/KeyboardLayout.swift`) | unknown | done (`crates/reflex-act/src/mac/layout.rs`) | – | fits |
| 35 | Scroll | yes | yes [M] | done, `Scroll` step (`routine.rs`) | – | fits |
| 36 | Drag, hold mouse | yes (`commands.py`) | not documented | not built | pixel route plus gate | fits |
| 37 | Pinch or zoom gestures | no | no [M] | not built | – | skip |
| 38 | Act without taking focus or the pointer | yes on macOS (`Executor.swift` background) | no; uses its own cursor [H] | done: `background_mode` (`crates/reflex-app/src/settings.rs`; `open -g` in `input.rs`) | – | fits |
| 39 | Open or switch apps | yes (`FreefallCore/OpenTarget.swift`) | yes, in demos [M] | done; 0.6–0.75 s after end of speech (README) | – | fits |
| 40 | Quit an app | partial: by key chord, always asks | unknown | done, normal quit (README) | – | fits |
| 41 | Window control (minimize, full screen, new or close window) | no, key chords only | unknown | done or in shadow: system routes (`docs/PLAN.md` section 4) | live runs | fits |
| 42 | Open a URL or mailto | yes (`open_links.py`) | yes, browser demos [M] | done, `open` for known schemes (`input.rs`) | – | fits |
| 43 | Menu commands read from the menu bar | no (keyboard advice in the prompt) | unknown | behind a switch: menu scanner (`crates/reflex-app/src/menus.rs`, D41) | one real run | fits |
| 44 | System settings (volume, dark mode, Focus…) | no | unknown | done: system calls and routes (`crates/reflex-act/src/mac/system.rs`) | – | fits |
| 45 | Clipboard | partial: copies a screenshot crop | unknown | not built | copy and paste routes | fits |
| 46 | File actions | opens folders only | "edits files" [D], third-party only | not built | Finder routes plus gate | fits |
| 47 | Shell commands | no (deny list) | not documented | not built | – | skip |
| 48 | Draw in an app with the mouse | yes (`brain/prompt.py` `DRAW_IN_APP`) | unknown | not built | needs drag (#36) | fits; low value |

### Perception

| # | Capability | FF | Sky | Reflex today | What it would take | Rules |
|---|---|---|---|---|---|---|
| 49 | Accessibility tree | yes, but only in Private mode (`FreefallApp/AppState.swift`) | not documented | done, every request (`crates/reflex-ax`) | – | fits |
| 50 | Screenshots or video | yes: ScreenCaptureKit, 1280 px JPEG (`FreefallClient/Capture.swift`) | yes, continuous [L] | partial: change gate with a 1024 px cap (`crates/reflex-plan/src/frames.rs`); no capture source | capture source | switch |
| 51 | OCR | no | not documented | not built | Apple Vision, on the machine | fits |
| 52 | Password fields kept out of frames | blacked out on macOS (`FreefallClient/SecureFieldMask.swift`) | not documented | done differently: refuses frames of a window with a secure field (`realtime.rs`) | – | fits |
| 53 | Several displays | partial: one display captured per session | not documented | partial: overlay covers all screens (`ReflexShellCore/GhostCursor.swift`) | – | fits |
| 54 | Zoom into a region | yes, `inspect` (`brain/prompt.py`) | unknown | not built | with #50 | switch |

### Safety

| # | Capability | FF | Sky | Reflex today | What it would take | Rules |
|---|---|---|---|---|---|---|
| 55 | Gate made of fixed rules | yes, deny list plus always-ask chords (`safety/gate.py`) | no; model classifiers [S] | done (`crates/reflex-gate`); audit caught 0 missed of 255 labels (commit 5d1d2b5) | – | fits |
| 56 | Model risk score inside the gate | yes, decider at 0.6 (`safety/gate.py`) | yes, probes plus a reasoning model [S] | none | – | conflicts; skip |
| 57 | Confirm before send or delete | yes, countdown pill (`FreefallClient/InjectedInput.swift`) | yes, pauses a few seconds [L] | done, confirm card, answerable by voice (D45) | – | fits |
| 58 | Esc twice stops everything | yes, within 1 s (`safety/killswitch.py`) | yes, within 1 s [H] | done, within 600 ms (`crates/reflex-act/src/mac/killswitch.rs`) | – | fits |
| 59 | User input takes over | yes | yes, may take the pointer back [H] | done (`crates/reflex-act/src/engine.rs` `user_active_within`) | – | fits |
| 60 | Dry run | yes | no | done (README, D42) | – | fits |
| 61 | Only one agent acts at a time | yes, file lock (`safety/acting.py`) | n/a | not found | lock in `serve` | fits |
| 62 | List of places data may go | yes (`safety/egress.py`) | n/a | partial: frames off by default, `frame_apps` allowlist (`realtime.rs`) | one allowlist setting | fits |
| 63 | Spend caps | no | usage allowance, pauses at 50% [H] | done: per request, day and month (`realtime_wire.rs`, D31) | – | fits |
| 64 | Misuse monitoring (bio, cyber) | no | yes [S] | not built | – | skip |

### Memory and learning

| # | Capability | FF | Sky | Reflex today | What it would take | Rules |
|---|---|---|---|---|---|---|
| 65 | Record and replay routines | brain only, no client uses it (`tasks/routines.py`) | no | done (`crates/reflex-learn`, `crates/reflex-store`) | – | fits |
| 66 | History window | yes (`FreefallApp/HistoryView.swift`) | chat history in ChatGPT [H] | done (`swift/Sources/ReflexShell/HistoryWindow.swift`) | – | fits |
| 67 | Replay a past task as a dry run | yes (`HistoryView.swift`) | no | not built | History button | fits |
| 68 | Learned phrases and sound exemplars | no | no | done or behind a switch (D38, D44) | – | fits |

### Overlay and feedback

| # | Capability | FF | Sky | Reflex today | What it would take | Rules |
|---|---|---|---|---|---|---|
| 69 | Animated companion cursor | yes, the Drop (`UI/Flight.swift`) | own cursor [L] | done: cat and yarn-ball pointer (`swift/Sources/ReflexShell/GhostCursorWindow.swift`, D50) | – | fits |
| 70 | Point and guide without acting | yes, Guide mode (`brain/prompt.py` `GUIDE_PROMPT`) | yes [H] | partial: show-me shell side done, engine in progress (`docs/TODO.md` G) | finish the engine side | fits |
| 71 | Shapes: box, circle, arrow, numbered steps, labels | yes, 15 verbs (`src/freefall/draw.py`) | yes, drawings and annotations [L] | partial: loop round one element, uncommitted (D55) | arrows and steps for multi-step answers | fits |
| 72 | Written answer card | yes, `answer` (`draw.py`) | yes, text [L] | done: short replies in the pill (`crates/reflex-app/tests/reply.rs`) | – | fits |
| 73 | Drawings follow a moving window or element | yes, 8 Hz (`UI/DrawOverlay.swift`) | unknown | not built | re-read the frame while the loop is held | fits |
| 74 | Close a drawing with an X | yes | yes [H] | partial: Esc or a new request clears it | hover X | fits |
| 75 | Action speed setting | pointer speed setting (`UI/Theme.swift`) | Deliberate, Balanced, Fast [H] | done, speed modes (`crates/reflex-app/src/settings.rs`) | – | fits |
| 76 | Onboarding with permissions | yes | yes [H] | done (`OnboardingView.swift`) | – | fits |
| 77 | Practice or demo mode | demo model plus practice dry run | no | done, Practice window | – | fits |

### Settings, distribution and platforms

| # | Capability | FF | Sky | Reflex today | What it would take | Rules |
|---|---|---|---|---|---|---|
| 78 | Keys kept in the Keychain | yes (`FreefallClient/KeychainWrite.swift`) | n/a | done (`crates/reflex-app/src/config.rs`) | – | fits |
| 79 | Launch at login | yes | unknown | done (`ReflexShellCore/Settings.swift`) | – | fits |
| 80 | Signed auto-update | code exists but cannot work: `update_keys.json` is empty | through the ChatGPT app | not built | signing identity | human |
| 81 | Signed and notarized app | no, ad-hoc signed (`scripts/build_dmg.sh`) | yes | not built | signing identity | human |
| 82 | DMG or install script | yes (`scripts/build_dmg.sh`, `install.sh`) | n/a | not built | after #81 | fits |
| 83 | macOS | yes, Apple silicon | yes, macOS 26 or later [H] | done, macOS 14 or later, Apple silicon (README) | – | fits |
| 84 | Windows | partial, never run on real Windows (`clients/windows/README.md`) | "soon" [L] | not built | – | skip (D1) |
| 85 | Linux | partial, tested only on Xvfb; input cannot be driven (`clients/core/src/runner.rs` TODO) | no | not built | – | skip (D1) |
| 86 | Works fully offline | yes, with local speech-to-text and Ollama | no, cloud only [L] | done for tiers 1 and 2 | – | fits |
| 87 | Screen and audio not retained | local logs only (`telemetry.py`) | not retained; flagged transcripts may be kept [L] | done: no telemetry (`crates/reflex-app/src/lib.rs`), hashed log mode | – | fits |

### Benchmarks

| # | Capability | FF | Sky | Reflex today | What it would take | Rules |
|---|---|---|---|---|---|---|
| 88 | Speed benchmark | simulated only; search action p50 2,058 ms (`BENCHMARKS.md`) | ratios only: 17× and 26× faster responses; about 2 min per OSWorld 2.1 task vs 11 min before [L] | partial: `reflex-bench`; latencies withheld until an idle-machine run (`docs/TODO.md` C) | idle-machine run | fits |
| 89 | Task-success suite | none with results (`bench_live.py`, no data) | OSWorld 2.1 time per task, success rate not published [L] | not built | apps, keys, go-ahead (`docs/TODO.md` J) | human |
| 90 | Measured latency on real speech | none | none | open an app: 0.6–0.75 s (README) | – | fits |

Rows: 90. The Freefall code read behind them counted 86 distinct items. The Skydive research listed about 45 documented points.

---

## Roadmap

Most valuable first, within each group.

### Usable now with small work (local, fits the rules)

1. **Locate: visibility check.** Do not draw a loop around a row that is scrolled out of view; say so instead (see above).
2. **Locate: re-read the frame about 8 times a second while the loop is held,** and fade it out if the element goes away.
3. **Wire `locate.rs` into `session.rs`, and finish show-me on the engine side** (#70).
4. **Locate: re-read the tree every 0.25 s for up to about 1 s before saying "not found",** and prefer elements in a sheet or dialog.
5. **Act on streaming partials when tier 1 is sure** (#3), so Reflex starts before the key is released.
6. **Barge-in** (#4): a new press cancels and replaces the running request.
7. **Arrows, numbered steps and labels on the overlay** (#71), for multi-step "show me how".
8. **Per-app notes or custom instructions** (#27), sent only with a planner call.
9. **OCR with Apple Vision on the machine** (#51), as a locate fallback when there is no accessibility node.
10. **MCP server over `reflex serve`** (#7), so other agents can call Reflex's local routines.
11. **Lock so only one Reflex acts at a time** (#61).
12. **Right-click and double-click on the pixel route** (#32), still behind its switch.
13. **Replay a past request as a dry run from History** (#67).
14. **Clipboard and Finder file routes** (#45, #46), through the gate.
15. **Microphone picker** (#16).

### Needs the human's go-ahead (keys, apps, spend)

1. **Turn tier 2 on** (D54): choose the model.
2. **Step planning on real app trees** (`docs/TODO.md` E).
3. **Vision grounder for locate, behind a switch.** Prefer a local MLX or LM Studio model; copy Freefall's calibration.
4. **OpenAI-compatible planner adapter** (#20), so local servers and other clouds can be used.
5. **Realtime backend with a real provider and a screen capture source** (#5, #22, #50).
6. **Signed build, notarisation and signed auto-update** (#80–82).
7. **Benchmark suite on real apps and the Freefall comparison** (#89); OSWorld-style timing to set against Skydive's published figures.
8. **Multilingual local speech model** (#15), French first.
9. **Using a ChatGPT plan through the Codex CLI** (#21).

### Conflicts with Reflex's rules, or out of scope: skip

- A model inside the safety gate (#56). Freefall's risk score and Skydive's classifiers both do this.
- Cloud speech-to-text, or always-on audio and video streaming as the default path (#5, #11).
- Misuse monitoring of the bio/cyber kind (#64), which needs a cloud model.
- Windows and Linux (#84, #85), under D1.
- Shell commands (#47) and pinch gestures (#37).

## What Reflex does that neither does

- **Learning:** a request the cloud model solves once becomes a saved routine that then runs with no model (D38, `crates/reflex-learn`). Freefall's routines cannot be reached from any of its clients; Skydive has none.
- **Model-free checks:** every step is checked against the accessibility tree with no model (`crates/reflex-ax/src/checker.rs`).
- **A model-free safety gate:** fixed rules, gate clearing rules apply only on surfaces known to be native (D52), and a word list audited at 0 missed of 255.
- **Acting routes:** a direct call, a deep link or an accessibility action comes before keys and pixels. Neither of the others uses deep links or menu routes read from an app's menu bar (D41).
- **Speech:** the recognizer prefers known command phrases (D44), and personal sound exemplars sit behind a switch.
- **Spend caps** per request, day and month, checked before each turn (D31).
- **Calendar:** a local "next meeting" time parser for locating an event (`locate.rs` `next_event`).
- **Verification of mined routes:** routes found by mining are verified before they are ever matched (D53).
