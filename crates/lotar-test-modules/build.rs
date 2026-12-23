use std::collections::BTreeSet;
use std::env;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR must be set"));
    let crates = manifest_dir.parent().expect("crates/lotar-test-modules has a parent");
    let mut out = String::new();
    for name in ["lotar-lib", "lotar-agent"] {
        let package = crates.join(name);
        // Absolute, so another checkout that builds into this target/ reruns
        // the script (DEV-919). Cargo scans the folder recursively.
        println!("cargo::rerun-if-changed={}", package.join("tests").display());
        println!("cargo::rerun-if-changed={}", package.join("Cargo.toml").display());
        let macro_name = format!("{}_tests", name.replace('-', "_"));
        writeln!(out, "#[macro_export]\nmacro_rules! {macro_name} {{\n    () => {{").expect("write to a string");
        for module in integration_modules(&package) {
            writeln!(out, "        mod {module};").expect("write to a string");
        }
        out.push_str("    };\n}\n");
    }
    // Watching the folders replaces cargo's default, this package's files.
    println!("cargo::rerun-if-changed={}", manifest_dir.join("build.rs").display());
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR must be set"));
    fs::write(out_dir.join("modules.rs"), out).expect("write modules.rs");
}

/// The files in `tests/`, without the roots of the test binaries (the
/// `[[test]]` paths in Cargo.toml) and the modules the other roots declare.
fn integration_modules(package: &Path) -> BTreeSet<String> {
    let tests = package.join("tests");
    let mut modules: BTreeSet<String> = fs::read_dir(&tests)
        .expect("read tests/")
        .map(|entry| entry.expect("read tests/ entry").path())
        .filter(|path| path.is_file() && path.extension().is_some_and(|ext| ext == "rs"))
        .map(|path| path.file_stem().and_then(|stem| stem.to_str()).expect("UTF-8 test file name").to_owned())
        .collect();
    let manifest = read(&package.join("Cargo.toml"));
    for root in manifest.lines().filter_map(|line| line.strip_prefix("path = \"tests/")?.strip_suffix(".rs\"")) {
        assert!(modules.remove(root), "Cargo.toml names tests/{root}.rs, which does not exist");
        if root != "integration" {
            for module in read(&tests.join(format!("{root}.rs"))).lines().filter_map(|line| line.strip_prefix("mod ")?.strip_suffix(';')) {
                modules.remove(module);
            }
        }
    }
    modules
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
}
