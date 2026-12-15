# reflex-types

Shared types, traits and schemas for Reflex. This crate is the frozen interface between work packages: only the orchestrator edits it.

It holds the routine schema, the predicate grammar and parser, slot templates, the accessibility tree model, and the traits every other crate implements or consumes (`AxSource`, `InputSink`, `Checker`, `KillSwitch`, `SafetyGate`, `DecisionModel`, `Embedder`, `LlmProvider`, `Planner`, `Store`, `Recorder`, `Transcriber`).

## Run the tests

```sh
cargo test -p reflex-types
```
