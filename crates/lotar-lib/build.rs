use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    // Declare the custom `no_git_tests` cfg so `check-cfg` doesn't flag it.
    println!("cargo::rustc-check-cfg=cfg(no_git_tests)");
    println!("cargo::rustc-check-cfg=cfg(lotar_require_git)");
    // Printed before any conditional return so a warm target directory still
    // re-evaluates the probe when only this environment variable flips.
    println!("cargo::rerun-if-env-changed=LOTAR_REQUIRE_GIT");

    // The library is crates/lotar-lib (DEV-497); REPO_ROOT gives it and its
    // tests the repository root, for docs/ and other files outside the crate.
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR must be set"));
    // Another checkout that builds into this target/ leaves its output here
    // (same package hash, same relative paths). An absolute path differs per
    // checkout, so cargo reruns the script, whatever the cwd (DEV-919, DEV-927).
    println!("cargo::rerun-if-changed={}", manifest_dir.join("build.rs").display());
    let repo_root = manifest_dir.parent().and_then(Path::parent).expect("crates/lotar-lib is two levels below the root").to_path_buf();
    println!("cargo::rustc-env=REPO_ROOT={}", repo_root.display());
    // Inside the workspace the OpenAPI spec comes from the repository's
    // docs/. A packaged crate (cargo package, crates.io) sits in a folder
    // named lotar-lib-<version> with no repository around it, so it carries a
    // copy in its own docs/, which scripts/stage-crates.mjs makes (DEV-507).
    // The help pages are embedded by crates/lotar-web-assets and injected by
    // the binary, so a docs/help edit doesn't recompile the library; the
    // library's tests read them from LOTAR_DOCS_DIR/help (DEV-1225). The web
    // UI is embedded there too, so a web build doesn't rerun this script.
    let docs_dir = if manifest_dir.ends_with("crates/lotar-lib") {
        println!("cargo:rerun-if-changed=../../docs/openapi.json");
        repo_root.join("docs")
    } else {
        println!("cargo:rerun-if-changed=docs/openapi.json");
        manifest_dir.join("docs")
    };
    assert!(docs_dir.join("openapi.json").is_file(), "{} has no openapi.json: run `node scripts/stage-crates.mjs` before `cargo package`", docs_dir.display());
    println!("cargo::rustc-env=LOTAR_DOCS_DIR={}", docs_dir.display());
    embed_compressed_openapi(&docs_dir);

    // Some sandboxed runtimes (e.g. certain agent harnesses) forbid creating
    // anything named `.git`, which makes every integration test that runs
    // `git init` fail with "Operation not permitted". Probe for that here so
    // LOTAR_REQUIRE_GIT=1 can refuse to build on a designated runner that
    // lost the capability. DEV-79: the historical `no_git_tests` cfg is no
    // longer emitted - Git-dependent tests always compile and runtime
    // selection (scripts/rust-test-runner.mjs + the gitless nextest profile)
    // together with the fail-closed require_git() probe own exclusion.
    //
    // Probe the system temp dir (where tempfile-based tests actually create
    // their repos) in addition to OUT_DIR: some sandboxes allow `.git` inside
    // the workspace but deny it elsewhere, which OUT_DIR alone would miss.
    let mut git_denied = false;
    if let Ok(out_dir) = env::var("OUT_DIR") {
        let probe = PathBuf::from(&out_dir).join(".git");
        if fs::create_dir(&probe).is_err() {
            git_denied = true;
        } else {
            let _ = fs::remove_dir(&probe);
        }
    }
    let temp_probe = env::temp_dir().join(format!(".git-probe-{}", std::process::id()));
    if fs::create_dir(&temp_probe).is_err() {
        git_denied = true;
    } else {
        let _ = fs::remove_dir(&temp_probe);
    }
    // `LOTAR_REQUIRE_GIT=1` marks a runner as designated to exercise the real
    // git-dependent tests (CI): refuse to build if the capability probe failed,
    // instead of silently compiling them out. Any other non-empty value is a
    // configuration error, mirroring LOTAR_SMOKE_REQUIRE_GIT's strictness.
    let require_git = match env::var("LOTAR_REQUIRE_GIT") {
        Ok(value) if value == "1" => true,
        Ok(value) if value.is_empty() => false,
        Ok(value) => panic!("LOTAR_REQUIRE_GIT must be set to '1' or left unset; got {value:?}"),
        Err(env::VarError::NotPresent) => false,
        Err(err) => panic!("LOTAR_REQUIRE_GIT is not valid unicode: {err}"),
    };
    if require_git {
        println!("cargo::rustc-cfg=lotar_require_git");
    }
    if git_denied && require_git {
        panic!(
            "LOTAR_REQUIRE_GIT=1 requires real git capability, but creating a '.git' directory is denied in this environment; refusing to build on a designated full-coverage runner"
        );
    }
}

/// DEV-221: the OpenAPI spec is embedded gzip-compressed (about a third of
/// its size) and decompressed when served. Writes `openapi.json.gz` to OUT_DIR.
fn embed_compressed_openapi(docs_dir: &Path) {
    use std::io::Write;
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR must be set"));
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(&fs::read(docs_dir.join("openapi.json")).expect("read docs/openapi.json")).expect("gzip in memory");
    fs::write(out_dir.join("openapi.json.gz"), encoder.finish().expect("gzip in memory")).expect("write openapi.json.gz");
}
