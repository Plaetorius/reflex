//! The `reflex` binary: the engine behind the Reflex menu-bar app.
//!
//! - [`Session`]: the UI-free core. It owns the store, the matcher, the
//!   executor, the gate, the checker, the recorder and the optional
//!   transcriber and fallback planner; it takes [`Input`]s and sends
//!   [`UiEvent`]s. Fully testable headless against the fixture world.
//! - [`cli`]: the command-line face (`reflex run`, `repl`, `routes`, `apps`,
//!   `doctor`, `serve`).
//! - [`serve`] and [`protocol`]: `reflex serve`, the engine as a child
//!   process of the Swift menu-bar shell (`swift/`), JSON lines on stdin and
//!   stdout. The shell holds no logic.
//!
//! Dry run is the default everywhere. Nothing here makes a network call;
//! the fallback planner crate owns that. No telemetry.

pub mod ask;
pub mod automation;
pub mod cli;
pub mod config;
pub mod confirm;
pub mod confirms;
pub mod doctor;
pub mod draw;
pub mod early;
pub mod events;
pub mod everyday;
pub mod fallback;
pub mod front;
pub mod learn;
pub mod locate;
pub mod lock;
pub mod lookup;
pub mod menus;
pub mod ocr_locate;
pub mod outcome;
pub mod paths;
pub mod pick;
pub mod practice;
pub mod prefs;
pub mod press;
pub mod protocol;
pub mod record;
pub mod replay;
pub mod reply;
pub mod serve;
pub mod session;
pub mod settings;
pub mod setup;
pub mod shapes;
pub mod socket;
pub mod tier2;
pub mod timing;
pub mod vocab;
pub mod window;

pub use config::Config;
pub use events::{channel_sink, EventSink, Input, Status, UiEvent};
pub use session::{Parts, Session, SessionError, StopHandle, StoreLoader};
