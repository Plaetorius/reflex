//! Exercises MacAx and EventChecker against the native fixture app.

#![cfg(target_os = "macos")]

use fixture_app::{app_id, ids, titles, BUNDLE_ID};
use objc2_app_kit::NSRunningApplication;
use objc2_application_services::AXUIElement;
use objc2_core_foundation::{CFString, CFType};
use reflex_ax::{EventChecker, MacAx};
use reflex_types::{AxNode, AxSource, CancelToken, CheckOutcome, Checker, Predicate};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

static FIXTURE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

struct FixtureGuard;

impl Drop for FixtureGuard {
    fn drop(&mut self) {
        let _ = Command::new("pkill").args(["-x", "fixture-app"]).status();
    }
}

fn require_accessibility(ax: &MacAx) {
    assert!(
        ax.trusted(),
        "Accessibility permission is not granted to the process running the tests; grant it in System Settings > Privacy & Security > Accessibility to the app hosting this shell (the terminal or IDE that launched cargo), then re-run with --ignored."
    );
}

fn open_url(url: &str) {
    let status = Command::new("open").arg(url).status().unwrap();
    assert!(status.success(), "could not open fixture URL {url}");
}

fn start_fixture() -> FixtureGuard {
    let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let workspace = workspace.canonicalize().unwrap();
    let bundle_output = workspace.join("target/reflex-ax/fixture-bundle");
    let build_target = workspace.join("target/reflex-ax/fixture-build");
    let status = Command::new(workspace.join("crates/fixture-app/scripts/bundle.sh"))
        .arg(&bundle_output)
        .env("CARGO_TARGET_DIR", build_target)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "could not build the native fixture bundle"
    );
    let guard = FixtureGuard;
    let status = Command::new("open")
        .arg(bundle_output.join("Fixture.app"))
        .status()
        .unwrap();
    assert!(status.success(), "could not launch the native fixture");

    let ax = MacAx::new();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if ax.snapshot(&app_id()).is_ok_and(|tree| {
            tree.root
                .find(&reflex_types::Selector::id(ids::SEARCH))
                .is_some()
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "fixture did not become accessible"
        );
        thread::sleep(Duration::from_millis(100));
    }
    open_url("reflexfixture://reset");
    guard
}

fn node<'a>(tree: &'a reflex_types::AxTree, id: &str) -> &'a AxNode {
    tree.root
        .find(&reflex_types::Selector::id(id))
        .unwrap_or_else(|| panic!("fixture tree is missing element {id}"))
}

fn set_password_value() {
    let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(
        &objc2_foundation::NSString::from_str(BUNDLE_ID),
    );
    let app = apps.iter().find(|app| !app.isTerminated()).unwrap();
    // SAFETY: this creates an application AX element for the running fixture process.
    let root = unsafe { AXUIElement::new_application(app.processIdentifier()) };
    let identifier = CFString::from_static_str("AXIdentifier");
    let children_attribute = CFString::from_static_str("AXChildren");
    let mut pending = vec![root];
    while let Some(element) = pending.pop() {
        let mut raw_identifier = std::ptr::null();
        // SAFETY: raw_identifier is a live output pointer; on success AX returns a retained CF value.
        let result = unsafe {
            element.copy_attribute_value(&identifier, std::ptr::NonNull::from(&mut raw_identifier))
        };
        if result == objc2_application_services::AXError::Success {
            if let Some(raw_identifier) = std::ptr::NonNull::new(raw_identifier.cast_mut()) {
                // SAFETY: success transfers one retained CF reference, owned here exactly once.
                let value = unsafe { objc2_core_foundation::CFRetained::from_raw(raw_identifier) };
                if value
                    .downcast_ref::<CFString>()
                    .is_some_and(|value| value.to_string() == ids::PASSWORD)
                {
                    let password = CFString::from_str("hunter2");
                    let password: &CFType = password.as_ref();
                    // SAFETY: the AX attribute is writable and the CFString is a valid AXValue.
                    let result = unsafe {
                        element.set_attribute_value(&CFString::from_static_str("AXValue"), password)
                    };
                    assert_eq!(result, objc2_application_services::AXError::Success);
                    return;
                }
            }
        }

        let mut raw_children = std::ptr::null();
        // SAFETY: raw_children is a live output pointer; on success AX returns a retained CF value.
        let result = unsafe {
            element.copy_attribute_value(
                &children_attribute,
                std::ptr::NonNull::from(&mut raw_children),
            )
        };
        if result == objc2_application_services::AXError::Success {
            if let Some(raw_children) = std::ptr::NonNull::new(raw_children.cast_mut()) {
                // SAFETY: success transfers one retained CF reference, owned here exactly once.
                let children = unsafe { objc2_core_foundation::CFRetained::from_raw(raw_children) };
                if let Ok(children) = children.downcast::<objc2_core_foundation::CFArray>() {
                    // SAFETY: AXChildren is an array of AXUIElements, which are CF objects, and each element is still checked by downcast.
                    let children = unsafe {
                        objc2_core_foundation::CFRetained::cast_unchecked::<
                            objc2_core_foundation::CFArray<CFType>,
                        >(children)
                    };
                    for child in children.iter() {
                        if let Ok(child) = child.downcast::<AXUIElement>() {
                            pending.push(child);
                        }
                    }
                }
            }
        }
    }
    panic!("fixture password field was not found through Accessibility");
}

#[test]
#[ignore]
fn native_fixture_contract_events_checker_and_receiver_shutdown() {
    let _serial = FIXTURE_LOCK.get_or_init(|| Mutex::new(())).lock().unwrap();
    let ax = MacAx::new();
    require_accessibility(&ax);
    let _fixture = start_fixture();

    let tree = ax.snapshot(&app_id()).unwrap();
    assert_eq!(tree.root.role, "Application");
    assert!(tree
        .window_title
        .as_deref()
        .is_some_and(|title| title.starts_with("Fixture")));
    assert!(tree.captured_unix_ms > 0);
    for (id, role, title) in [
        (ids::WINDOW, "Window", Some("Fixture")),
        (ids::SEARCH, "TextField", None),
        (ids::RESULTS, "List", None),
        (ids::MESSAGE, "TextField", None),
        (ids::SEND, "Button", Some(titles::SEND)),
        (ids::TRANSCRIPT, "List", None),
        (ids::DELETE, "Button", Some(titles::DELETE)),
        (ids::CANCEL, "Button", Some(titles::CANCEL)),
        (ids::PASSWORD, "TextField", None),
        (ids::MUTE, "CheckBox", Some(titles::MUTE)),
        (ids::STATUS, "StaticText", None),
    ] {
        let element = node(&tree, id);
        assert_eq!(element.role, role, "role for {id}");
        if let Some(title) = title {
            assert_eq!(element.title.as_deref(), Some(title), "title for {id}");
        }
    }
    let mute_value = node(&tree, ids::MUTE).value.as_deref().unwrap();
    assert!(mute_value == "0" || mute_value == "1");

    set_password_value();
    let secure_tree = ax.snapshot(&app_id()).unwrap();
    let password = node(&secure_tree, ids::PASSWORD);
    assert!(password.secure);
    assert_eq!(password.value, None);
    let mut contains_secret = false;
    secure_tree.root.walk(&mut |element| {
        contains_secret |= element
            .value
            .as_deref()
            .is_some_and(|value| value.contains("hunter2"));
        contains_secret |= element
            .title
            .as_deref()
            .is_some_and(|title| title.contains("hunter2"));
    });
    assert!(!contains_secret);
    assert!(!secure_tree.to_text(10_000).contains("hunter2"));

    let events = ax.subscribe(&app_id()).unwrap();
    open_url("reflexfixture://user?id=U3");
    let event = events.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(event.app, app_id());

    open_url("reflexfixture://reset");
    let checker = EventChecker::new(Arc::new(MacAx::new()));
    let delayed_open = thread::spawn(|| {
        thread::sleep(Duration::from_millis(100));
        open_url("reflexfixture://user?id=U3");
    });
    let predicate: Predicate = "window.title contains Maria".parse().unwrap();
    let outcome = checker.wait_for(
        &app_id(),
        &predicate,
        Duration::from_secs(5),
        &CancelToken::new(),
    );
    delayed_open.join().unwrap();
    match outcome {
        CheckOutcome::Passed {
            app_response,
            feedback,
        } => println!(
            "measured on the native fixture: app_response={app_response:?}, feedback={feedback:?}"
        ),
        other => panic!("expected checker to pass, got {other:?}"),
    }

    open_url("reflexfixture://reset");
    let before = ax.active_subscriptions();
    let receiver = ax.subscribe(&app_id()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while ax.active_subscriptions() <= before && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(ax.active_subscriptions() > before);
    drop(receiver);
    open_url("reflexfixture://user?id=U1");
    open_url("reflexfixture://reset");
    let deadline = Instant::now() + Duration::from_secs(3);
    while ax.active_subscriptions() != before && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(ax.active_subscriptions(), before);
}
