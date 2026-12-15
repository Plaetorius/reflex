//! Prints the evaluation table of the default gate over `eval/cases.txt`.
//!
//! Run with `cargo run -p reflex-gate --example eval`.

use reflex_gate::eval::{cases, evaluate};
use reflex_gate::WordGate;

fn main() {
    let report = evaluate(&WordGate::new(), &cases());
    print!("{}", report.table());
}
