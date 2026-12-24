//! DEV-482: the macOS release binaries ship Developer ID-signed and notarized
//! under a fixed identifier, and the job that signs them runs no build code.

fn workflow(source: &str) -> serde_yaml_ng::Value {
    serde_yaml_ng::from_str(source).unwrap()
}

fn runs(job: &serde_yaml_ng::Value) -> Vec<&str> {
    job["steps"].as_sequence().unwrap().iter().filter_map(|step| step["run"].as_str()).collect()
}

#[test]
fn macos_archives_reach_the_release_only_through_sign_macos() {
    let release = workflow(include_str!("../../../.github/workflows/release.yml"));
    let upload = release["jobs"]["build"]["steps"].as_sequence().unwrap().iter().find(|step| step["name"].as_str() == Some("Upload build output")).unwrap();
    assert_eq!(upload["with"]["name"].as_str(), Some("${{ matrix.target == 'macos' && 'unsigned' || 'release' }}-${{ matrix.artifact }}"));

    let sign = &release["jobs"]["sign-macos"];
    assert_eq!(sign["needs"].as_str(), Some("build"));
    assert_eq!(sign["permissions"]["contents"].as_str(), Some("read"));
    assert!(sign["permissions"]["id-token"].is_null());
    let artifacts: Vec<_> = sign["strategy"]["matrix"]["artifact"].as_sequence().unwrap().iter().filter_map(|a| a.as_str()).collect();
    assert_eq!(artifacts, ["macos-arm64", "macos-x64"]);
    for step in sign["steps"].as_sequence().unwrap() {
        let uses = step["uses"].as_str().unwrap_or_default();
        assert!(!uses.starts_with("actions/checkout@"), "sign-macos checks out code");
        let run = step["run"].as_str().unwrap_or_default();
        assert!(!run.contains("npm") && !run.contains("cargo"), "sign-macos runs build code: {run}");
    }
    let uploads: Vec<_> = sign["steps"].as_sequence().unwrap().iter().filter_map(|step| step["with"]["name"].as_str()).collect();
    assert_eq!(uploads, ["unsigned-${{ matrix.artifact }}", "release-${{ matrix.artifact }}"]);
}

/// Only what would ship a broken release without failing it: a release
/// signed under another identifier or team, not notarized, or with checksums
/// of the unsigned archives. Missing secrets and wrong codesign flags fail the
/// job by themselves.
#[test]
fn sign_macos_signs_with_the_fixed_identity_and_notarizes() {
    let release = workflow(include_str!("../../../.github/workflows/release.yml"));
    let sign = &release["jobs"]["sign-macos"];
    // macOS ties firewall and TCC grants to these: they never change.
    assert_eq!(sign["env"]["TEAM_ID"].as_str(), Some("3HKD37M482"));
    assert_eq!(sign["env"]["SIGN_IDENTITY"].as_str(), Some("Developer ID Application: Ravi Gairola (3HKD37M482)"));

    let scripts = runs(sign).join("\n");
    for expected in [
        "for bin in lotar lotar-agent-wrapper; do",
        "identifier=\"net.pyxzl.$bin\"",
        "--identifier \"$identifier\"",
        "grep -qx \"Identifier=$identifier\"",
        "grep -qx \"TeamIdentifier=$TEAM_ID\"",
        "xcrun notarytool submit",
        "--wait",
        // --type execute rejects a bare Mach-O as "does not seem to be an app".
        "spctl --assess --type install -vv \"dist/$bin\"",
        "source=Notarized Developer ID",
        "shasum -a 256 \"$NAME.tar.gz\" > \"$NAME.sha256\"",
    ] {
        assert!(scripts.contains(expected), "sign-macos lacks {expected}");
    }
}

#[test]
fn homebrew_verify_checks_the_developer_id_signature() {
    let verify = workflow(include_str!("../../../.github/workflows/homebrew-verify.yml"));
    let scripts = runs(&verify["jobs"]["homebrew-install-test"]).join("\n");
    assert!(scripts.contains("Identifier=net.pyxzl.lotar"), "{scripts}");
    assert!(scripts.contains("TeamIdentifier=3HKD37M482"), "{scripts}");
}

/// DEV-1684: GitHub often has no free arm64 Mac for a job, so every macOS job
/// of a release asks for an Intel one.
#[test]
fn macos_release_jobs_run_on_intel_runners() {
    let release = workflow(include_str!("../../../.github/workflows/release.yml"));
    let builds: Vec<_> = release["jobs"]["build"]["strategy"]["matrix"]["include"]
        .as_sequence()
        .unwrap()
        .iter()
        .filter(|entry| entry["target"].as_str() == Some("macos"))
        .map(|entry| (entry["os"].as_str().unwrap(), entry["rust_target"].as_str().unwrap(), entry["artifact"].as_str().unwrap()))
        .collect();
    assert_eq!(builds, [("macos-15-intel", "aarch64-apple-darwin", "macos-arm64"), ("macos-15-intel", "x86_64-apple-darwin", "macos-x64")]);
    assert_eq!(release["jobs"]["sign-macos"]["runs-on"].as_str(), Some("macos-15-intel"));
}
