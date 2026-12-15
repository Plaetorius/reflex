//! The `reflex-log` binary. See `reflex-log help`.
#![forbid(unsafe_code)]

use std::io;

fn main() {
    // args_os, because `args` panics on non-UTF-8 and the panic message would
    // print the argument, which may be private request text.
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let stdin = io::stdin();
    let code = reflex_log::cli::run(
        &args,
        &mut stdin.lock(),
        &mut io::stdout().lock(),
        &mut io::stderr().lock(),
    );
    std::process::exit(code);
}
