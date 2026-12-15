//! Tests scanning application bundles for registered URL schemes.

use plist::{Dictionary, Value};

use reflex_ax::scan_url_schemes;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::tempdir;

fn write_bundle(root: &Path, name: &str, value: Value, binary: bool) -> PathBuf {
    let path = root.join(name).join("Contents");
    fs::create_dir_all(&path).unwrap();
    let file = path.join("Info.plist");
    if binary {
        value.to_file_binary(&file).unwrap();
    } else {
        value.to_file_xml(&file).unwrap();
    }
    path.parent().unwrap().to_path_buf()
}
fn base(id: &str) -> Dictionary {
    let mut d = Dictionary::new();
    d.insert("CFBundleIdentifier".into(), Value::String(id.into()));
    d
}
fn strings(items: &[&str]) -> Value {
    Value::Array(items.iter().map(|s| Value::String((*s).into())).collect())
}

#[test]
fn reads_formats_names_schemes_and_one_level_nested_bundles() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let mut xml = base("xml.id");
    xml.insert(
        "CFBundleDisplayName".into(),
        Value::String("Display XML".into()),
    );
    write_bundle(root, "Xml.app", Value::Dictionary(xml), false);
    let mut binary = base("binary.id");
    binary.insert("CFBundleName".into(), Value::String("Binary Name".into()));
    binary.insert(
        "CFBundleURLTypes".into(),
        Value::Array(vec![
            Value::Dictionary({
                let mut d = Dictionary::new();
                d.insert("CFBundleURLSchemes".into(), strings(&[" RefLeX ", "MAIL"]));
                d
            }),
            Value::Dictionary({
                let mut d = Dictionary::new();
                d.insert("CFBundleURLSchemes".into(), strings(&["mail", "Other"]));
                d
            }),
        ]),
    );
    write_bundle(root, "Binary.app", Value::Dictionary(binary), true);
    write_bundle(
        root,
        "Empty.app",
        Value::Dictionary(base("empty.id")),
        false,
    );
    let utilities = root.join("Utilities");
    fs::create_dir_all(&utilities).unwrap();
    write_bundle(
        &utilities,
        "Nested.app",
        Value::Dictionary(base("nested.id")),
        false,
    );
    let deep = root.join("Plain").join("TooDeep");
    fs::create_dir_all(&deep).unwrap();
    write_bundle(
        &deep,
        "Hidden.app",
        Value::Dictionary(base("hidden.id")),
        false,
    );
    let report = scan_url_schemes(root);
    assert_eq!(report.apps.len(), 4);
    assert!(report.skipped.is_empty());
    let get = |id: &str| report.apps.iter().find(|a| a.bundle_id == id).unwrap();
    assert_eq!(get("xml.id").name, "Display XML");
    assert_eq!(get("binary.id").name, "Binary Name");
    assert_eq!(get("binary.id").schemes, ["reflex", "mail", "other"]);
    assert!(get("empty.id").schemes.is_empty());
    assert_eq!(get("nested.id").name, "Nested");
    assert!(report.apps.iter().all(|a| a.bundle_id != "hidden.id"));
}

#[test]
fn malformed_plist_is_skipped_and_missing_directory_is_empty() {
    let tmp = tempdir().unwrap();
    let app = tmp.path().join("Broken.app/Contents");
    fs::create_dir_all(&app).unwrap();
    fs::write(app.join("Info.plist"), b"not a plist").unwrap();
    let report = scan_url_schemes(tmp.path());
    assert!(report.apps.is_empty());
    assert_eq!(report.skipped.len(), 1);
    assert!(!report.skipped[0].reason.is_empty());
    assert!(scan_url_schemes(&tmp.path().join("missing"))
        .apps
        .is_empty());
}
