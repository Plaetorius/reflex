//! `reflex-mcp`: a Model Context Protocol server for Reflex.
//!
//! Stdio transport: one JSON-RPC 2.0 message per line on stdin, one per
//! line on stdout, nothing else on stdout. The JSON-RPC handling is written
//! by hand on `serde_json::Value` ([`jsonrpc`]).
//!
//! The server never acts by itself. It talks to the engine through the
//! [`engine::Backend`] trait: the real one ([`engine::SocketBackend`]) uses
//! the running Reflex's engine socket when there is one, and otherwise
//! ([`engine::ProcessBackend`]) spawns `reflex --dry --no-speech serve`; both
//! speak the line-JSON protocol (see `crates/reflex-app/README.md`, "The
//! serve protocol" and "The engine socket"); tests use a fake.
//!
//! Safety rules, all enforced here and not left to the caller:
//!
//! - Every request is a dry run unless the call asks for `real` AND the
//!   server was started with `--allow-real`. The engine starts in dry run
//!   and is put back in dry run after each real request.
//! - A confirm prompt is always answered no at once: an MCP caller can never
//!   confirm a risky step. The result says it needs confirmation at the
//!   keyboard.
//! - Every argument is untrusted text: checked for type, length and control
//!   characters, never passed to a shell.

pub mod engine;
pub mod jsonrpc;
pub mod server;
pub mod tools;

pub use engine::{
    default_socket, Backend, Engine, Event, ProcessBackend, RoutineInfo, RoutineList,
    SocketBackend, SocketEngine,
};
pub use server::{serve, Config};
