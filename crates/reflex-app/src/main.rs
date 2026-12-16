//! The `reflex` binary. See [`reflex_app::cli`].

fn main() {
    // Finder and `open` may add a `-psn_…` process serial number argument.
    let args: Vec<String> = std::env::args()
        .skip(1)
        .filter(|a| !a.starts_with("-psn"))
        .collect();
    std::process::exit(reflex_app::cli::main(&args));
}
