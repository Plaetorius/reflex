//! Read-only shape and timing of a real app's tree under `MacAx`'s limits.
//!
//! Run: `CARGO_TARGET_DIR=target/reflex-ax cargo run --release -p reflex-ax --example observe -- <bundle id> [snapshots]`
//!
//! Observe only: no input, no activation. When the app is not running it is
//! launched hidden (`open -g -j -b`) and asked to quit at the end; an app
//! that was already running is left as it was. Nothing shown on screen is
//! printed: no title, value, description, window title or identifier, only
//! roles (platform constants), counts, flags and times. Whether the menu
//! bar holds an item titled `File` is decided in memory and printed as
//! yes/no.

#[cfg(target_os = "macos")]
fn main() {
    use objc2_app_kit::NSRunningApplication;
    use objc2_foundation::NSString;
    use reflex_ax::{identifier_is_safe_to_record, CutReason, MacAx, ShownTexts};
    use reflex_types::{AppId, AxNode};
    use std::collections::BTreeMap;
    use std::process::Command;
    use std::time::{Duration, Instant};

    let args: Vec<String> = std::env::args().skip(1).collect();
    let bid = args
        .first()
        .expect("usage: observe <bundle id> [snapshots]")
        .clone();
    let n: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(5);
    let running = |bid: &str| -> Vec<i32> {
        NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(bid))
            .iter()
            .filter(|a| !a.isTerminated())
            .map(|a| a.processIdentifier())
            .collect()
    };
    let before = running(&bid);
    let launched = before.is_empty();
    let t0 = Instant::now();
    if launched {
        let ok = Command::new("open")
            .args(["-g", "-j", "-b", &bid])
            .status()
            .is_ok_and(|s| s.success());
        assert!(ok, "could not launch the app hidden");
    }
    let pid = loop {
        if let Some(pid) = running(&bid).into_iter().max() {
            break pid;
        }
        assert!(
            t0.elapsed() < Duration::from_secs(20),
            "the app did not start"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    println!("launched by this run: {launched}");

    let ax = MacAx::new();
    let app = AppId::from(bid.as_str());
    ax.pin_process(app.clone(), pid);
    // A constant shown as is, else `Other`.
    let safe = |s: &str| {
        if identifier_is_safe_to_record(s, &ShownTexts::none()) {
            s.to_owned()
        } else {
            "Other".to_owned()
        }
    };
    for i in 0..n {
        let since_launch = t0.elapsed();
        let t = Instant::now();
        let result = ax.snapshot_with_cuts(&app);
        let took = t.elapsed();
        let (tree, cuts) = match result {
            Ok(r) => r,
            Err(e) => {
                println!("snapshot {i}: error kind {}", error_kind(&e));
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
        };
        let mut reasons: BTreeMap<&str, usize> = BTreeMap::new();
        for c in &cuts {
            *reasons
                .entry(match c.reason {
                    CutReason::NodeLimit => "node",
                    CutReason::DepthLimit => "depth",
                    CutReason::TimeLimit => "time",
                    CutReason::RowLimit => "rows",
                    CutReason::EmptyWebArea => "empty_web_area",
                    CutReason::NotSearched => "not_searched",
                    CutReason::ReadFailed(_) => "read_failed",
                })
                .or_default() += 1;
        }
        let focused = tree.root.focused_node().map(|f| safe(&f.role));
        let mut file_menu = false;
        let mut web_areas = 0;
        let mut text_areas = 0;
        let mut windows = 0;
        let mut menu_items = 0;
        let mut marked = 0;
        let (mut ids, mut ids_ok) = (0, 0);
        let shown = ShownTexts::of(&tree);
        tree.root.walk(&mut |x: &AxNode| {
            if x.role == "MenuBarItem" && x.title.as_deref() == Some("File") {
                file_menu = true;
            }
            if x.role == "Window" {
                windows += 1;
            }
            if x.role == "TextArea" {
                text_areas += 1;
            }
            if x.role == "WebArea" {
                web_areas += 1;
            }
            if x.role == "MenuItem" {
                menu_items += 1;
                if x.value.as_deref() == Some("1") {
                    marked += 1;
                }
            }
            if let Some(id) = &x.identifier {
                ids += 1;
                if identifier_is_safe_to_record(id, &shown) {
                    ids_ok += 1;
                }
            }
        });
        println!(
            "snapshot {i} at {:.1} s: {:.1} ms, {} nodes, partial {}, cuts {:?}, focused {:?}, \
             windows {windows}, text areas {text_areas}, File menu {}, menu items {menu_items} ({marked} marked), web areas {web_areas}, \
             frontmost {}, identifiers {ids} ({ids_ok} recordable), pid matches {}",
            since_launch.as_secs_f64(),
            took.as_secs_f64() * 1000.0,
            tree.root.size(),
            tree.partial,
            reasons,
            focused,
            if file_menu { "yes" } else { "no" },
            tree.frontmost,
            tree.pid == Some(pid),
        );
        // Read failures name an attribute and an error code, both
        // platform constants; never on-screen text.
        for c in &cuts {
            if let CutReason::ReadFailed(e) = &c.reason {
                println!(
                    "  read failed at depth {}: {}",
                    c.path.len(),
                    safe_reason(e)
                );
            }
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    if launched {
        if let Some(a) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
            a.terminate();
        }
        let t = Instant::now();
        while running(&bid).contains(&pid) && t.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(100));
        }
        println!("quit: {}", !running(&bid).contains(&pid));
    }

    /// The attribute or child part of a read failure, letters, digits,
    /// spaces and punctuation of the fixed messages only.
    fn safe_reason(e: &str) -> String {
        e.chars()
            .filter(|c| c.is_ascii_alphanumeric() || " :()-".contains(*c))
            .take(80)
            .collect()
    }

    fn error_kind(e: &reflex_types::AxError) -> &'static str {
        match e {
            reflex_types::AxError::NotTrusted => "not_trusted",
            reflex_types::AxError::AppNotFound(_) => "app_not_found",
            reflex_types::AxError::Platform(_) => "platform",
            reflex_types::AxError::Ambiguous { .. } => "ambiguous",
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("observe needs macOS");
}
