//! Embeds the bundled app maps (`maps/*.yaml` at the workspace root) in the
//! library, so a binary carries the exact maps it was built with and never
//! reads bundled-trust files from disk at run time. `maps/phrases.yaml` is
//! not an app map: it is embedded on its own as the bundled phrase file.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

/// The bundled phrase file in `maps/`, which is not an app map.
const PHRASES_FILE: &str = "phrases.yaml";

fn main() {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let maps = manifest.join("..").join("..").join("maps");
    println!("cargo:rerun-if-changed={}", maps.display());
    let mut files: Vec<PathBuf> = fs::read_dir(&maps)
        .unwrap_or_else(|e| panic!("cannot read the bundled maps at {}: {e}", maps.display()))
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("yaml"))
                && p.file_name().and_then(|n| n.to_str()) != Some(PHRASES_FILE)
        })
        .collect();
    files.sort();
    let mut out = String::from(
        "/// The bundled app maps, `(file name, text)`, in file name order.\n\
         pub(crate) const BUNDLED_MAPS: &[(&str, &str)] = &[\n",
    );
    for f in &files {
        println!("cargo:rerun-if-changed={}", f.display());
        let name = f
            .file_name()
            .and_then(|n| n.to_str())
            .expect("UTF-8 file name");
        writeln!(
            out,
            "    ({name:?}, include_str!({:?})),",
            f.display().to_string()
        )
        .expect("write to a String");
    }
    out.push_str("];\n");
    let phrases = maps.join(PHRASES_FILE);
    println!("cargo:rerun-if-changed={}", phrases.display());
    if phrases.is_file() {
        writeln!(
            out,
            "/// The bundled phrase file, `maps/{PHRASES_FILE}`.\n\
             pub(crate) const BUNDLED_PHRASES: &str = include_str!({:?});",
            phrases.display().to_string()
        )
        .expect("write to a String");
    } else {
        out.push_str(
            "/// The bundled phrase file: none in this build.\n\
             pub(crate) const BUNDLED_PHRASES: &str = \"\";\n",
        );
    }
    let dest = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR")).join("bundled_maps.rs");
    fs::write(&dest, out).unwrap_or_else(|e| panic!("cannot write {}: {e}", dest.display()));
}
