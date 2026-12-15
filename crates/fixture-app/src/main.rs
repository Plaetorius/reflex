//! `fixture-app`: the native fixture window.
//!
//! On macOS this opens one AppKit window whose controls follow the fixture
//! contract, driven by the same [`fixture_app::FixtureModel`] as the headless
//! world. See the crate README for how to bundle and launch it.

#[cfg(target_os = "macos")]
mod app;

fn main() {
    #[cfg(target_os = "macos")]
    app::run();

    #[cfg(not(target_os = "macos"))]
    {
        eprintln!(
            "fixture-app: the native window needs macOS. Use fixture_app::FixtureWorld elsewhere."
        );
        std::process::exit(1);
    }
}
