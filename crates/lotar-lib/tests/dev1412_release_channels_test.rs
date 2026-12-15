//! DEV-1412: a release build reports its tag (`lotar 0.17.0-next.3`), so the
//! next build installed on this Mac can be told from the stable release of the
//! same Cargo version.

fn workflow(source: &str) -> serde_yaml_ng::Value {
    serde_yaml_ng::from_str(source).unwrap()
}

#[test]
fn release_builds_embed_and_check_the_tag() {
    let release = workflow(include_str!("../../../.github/workflows/release.yml"));
    let steps = release["jobs"]["build"]["steps"].as_sequence().unwrap();
    let position = |needle: &str| steps.iter().position(|step| step["run"].as_str().unwrap_or_default().contains(needle)).unwrap();
    let set = position("LOTAR_BUILD_VERSION=${GITHUB_REF_NAME#v}");
    let check = position("grep -aqF \"$LOTAR_BUILD_VERSION\"");
    assert!(set < position("cargo build --release") && set < position("cross build --release"));
    assert!(position("cargo build --release") < check && check < position("tar -czf"));

    let cross = include_str!("../../../Cross.toml");
    assert!(cross.contains("passthrough = [\"LOTAR_BUILD_VERSION\"]"), "{cross}");
}
