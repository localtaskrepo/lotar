#[test]
fn attempted_windows_smoke_runs_still_require_a_report_but_skipped_runs_do_not() {
    let workflow: serde_yaml_ng::Value = serde_yaml_ng::from_str(include_str!("../../../.github/workflows/ci.yml")).unwrap();
    let jobs = workflow["jobs"].as_mapping().unwrap();
    let steps = jobs
        .values()
        .filter_map(|job| job["steps"].as_sequence())
        .find(|steps| steps.iter().any(|step| step["name"].as_str() == Some("Run portable agent + automation smoke selection (browser-free)")))
        .expect("Windows portable smoke job");
    let run = steps.iter().find(|step| step["name"].as_str() == Some("Run portable agent + automation smoke selection (browser-free)")).unwrap();
    let rust_run =
        steps.iter().find(|step| step["run"].as_str().is_some_and(|run| run.contains("cargo nextest run"))).expect("Windows native Rust regressions");
    let rust_list =
        steps.iter().find(|step| step["run"].as_str().is_some_and(|run| run.contains("cargo nextest list"))).expect("Windows selected-test manifest");
    let compile_check = steps
        .iter()
        .find(|step| step["name"].as_str() == Some("Compile-check all Windows targets"))
        .expect("narrowed linking must preserve compilation of every Windows target");
    let compile_command = compile_check["run"].as_str().unwrap();
    assert!(compile_command.contains("cargo check --profile ci --all-targets --all-features"));
    assert!(compile_command.contains("if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }"));
    assert!(compile_check["continue-on-error"].is_null());
    assert!(steps.iter().position(|step| std::ptr::eq(step, compile_check)).unwrap() < steps.iter().position(|step| std::ptr::eq(step, rust_run)).unwrap());
    for step in [rust_run, rust_list] {
        let command = step["run"].as_str().unwrap();
        // Whole targets: the library's unit tests and the integration binary
        // take minutes to build on Windows (DEV-495).
        assert!(command.contains("--test windows_regressions --bin lotar-agent-wrapper"), "{command}");
        let flags: Vec<_> = command.split_whitespace().collect();
        for flag in ["--lib", "--tests", "--bins", "-E", "integration"] {
            assert!(!flags.contains(&flag), "Windows run and coverage manifest must not use {flag}: {command}");
        }
    }
    // `--test windows_regressions` selects the binary of that name in both
    // crates; lotar-agent holds the automation tests (DEV-655).
    let lib_binary = include_str!("windows_regressions.rs");
    let agent_binary = include_str!("../../lotar-agent/tests/windows_regressions.rs");
    let integration = [include_str!("integration.rs"), include_str!("../../lotar-agent/tests/integration.rs")];
    for (binary, others, module) in [
        (lib_binary, agent_binary, "storage_safety_test"),
        (lib_binary, agent_binary, "utils_scan_test"),
        (agent_binary, lib_binary, "automation_async_run_test"),
    ] {
        let line = format!("mod {module};");
        assert!(binary.contains(&line), "Windows regressions must include {module}");
        assert!(!others.contains(&line) && !integration.iter().any(|it| it.contains(&line)), "{module} belongs to one test binary only");
    }
    assert!(rust_run["run"].as_str().unwrap().contains("--retries 0"));
    assert!(rust_run["run"].as_str().unwrap().contains("--failure-output=immediate-final"));
    let upload = steps.iter().find(|step| step["name"].as_str() == Some("Upload Windows portable smoke report")).unwrap();
    let id = run["id"].as_str().expect("report guard requires a named test step");
    let condition = upload["if"].as_str().unwrap();
    for spec in ["fixtures.agent", "harness.agent-launcher", "api.agent-jobs", "cli.automation", "api.automation"] {
        assert!(
            run["run"].as_str().unwrap().contains(&format!("smoke/tests/{spec}.smoke.spec.ts")),
            "portable process regressions must also execute on Windows: {spec}"
        );
    }
    assert_eq!(run["env"]["LOTAR_SMOKE_REQUIRE_GIT"].as_str(), Some("1"));
    assert!(condition.contains("always()"), "reports must survive a failed test run");
    assert!(condition.contains(&format!("steps.{id}.outcome != 'skipped'")));
    assert!(condition.contains(&format!("steps.{id}.outcome != ''")));
    assert_eq!(upload["with"]["if-no-files-found"].as_str(), Some("error"));
    assert!(run["continue-on-error"].is_null(), "smoke failures remain failures");
    assert!(run["run"].as_str().unwrap().contains("if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }"));
}

#[test]
fn ci_uses_the_pinned_toolchain_and_keeps_profile_caches_independent() {
    let workflow: serde_yaml_ng::Value = serde_yaml_ng::from_str(include_str!("../../../.github/workflows/ci.yml")).unwrap();
    let channel = include_str!("../../../rust-toolchain.toml")
        .lines()
        .filter_map(|line| line.split_once('='))
        .find_map(|(key, value)| (key.trim() == "channel").then_some(value.trim()))
        .unwrap()
        .trim_matches('"');
    assert_eq!(workflow["env"]["RUST_TOOLCHAIN"].as_str(), Some(channel));
    for job in workflow["jobs"].as_mapping().unwrap().values() {
        for step in job["steps"].as_sequence().unwrap() {
            if action(step) == Some("dtolnay/rust-toolchain") {
                assert_eq!(step["with"]["toolchain"].as_str(), Some("${{ env.RUST_TOOLCHAIN }}"));
            }
            if action(step) == Some("Swatinem/rust-cache") {
                assert!(step["with"]["shared-key"].as_str().unwrap().contains("github.job"));
                assert_eq!(step["with"]["cache-on-failure"].as_bool(), Some(true));
            }
            if step["name"].as_str() == Some("Restore sccache") {
                let key = step["with"]["key"].as_str().unwrap();
                assert!(key.contains("github.job"));
                assert!(key.contains("github.run_id"));
                assert!(step["with"]["restore-keys"].as_str().unwrap().contains("github.job"));
            }
        }
    }

    // sccache keeps the workspace crates' build output, which rust-cache
    // drops (DEV-496). It needs non-incremental builds. Capped small, as it
    // holds only lotar's own crates, and saved only from pushes to main:
    // each save is a new cache entry, and uncapped per-run saves on three
    // jobs overflowed the 10 GB Actions cache limit (DEV-107).
    assert_eq!(workflow["env"]["CARGO_INCREMENTAL"].as_str(), Some("0"));
    for (name, job) in workflow["jobs"].as_mapping().unwrap() {
        let name = name.as_str().unwrap();
        let wrapper = job["env"]["RUSTC_WRAPPER"].as_str();
        if ["build_artifacts", "rust_checks", "windows_checks"].contains(&name) {
            assert_eq!(wrapper, Some("sccache"), "{name}");
            assert_eq!(job["env"]["SCCACHE_CACHE_SIZE"].as_str(), Some("256M"), "{name}");
            let steps = job["steps"].as_sequence().unwrap();
            let step =
                |wanted: &str| steps.iter().find(|step| step["name"].as_str() == Some(wanted)).unwrap_or_else(|| panic!("{name} is missing step {wanted:?}"));
            let restore = step("Restore sccache");
            let save = step("Save sccache");
            assert_eq!(restore["with"]["key"], save["with"]["key"], "{name}");
            let condition = save["if"].as_str().unwrap();
            assert!(condition.contains("github.event_name == 'push'"), "{condition}");
            assert!(condition.contains("refs/heads/main"), "{condition}");
            step("Install sccache");
            assert!(steps.iter().all(|step| step["name"].as_str() != Some("Cache sccache")), "use separate restore/save steps");
        } else {
            assert_eq!(wrapper, None, "{name} must not use sccache");
        }
    }
    // Newer pushes cancel the long Windows job, so it saves right after its
    // last compiling step instead of at the end (DEV-547).
    let windows = workflow["jobs"]["windows_checks"]["steps"].as_sequence().unwrap();
    let position = |wanted: &str| windows.iter().position(|step| step["name"].as_str() == Some(wanted)).unwrap();
    let save = position("Save sccache");
    let last_compile =
        windows.iter().rposition(|step| step["run"].as_str().is_some_and(|run| run.contains("cargo build") || run.contains("cargo nextest run"))).unwrap();
    assert_eq!(save, last_compile + 2, "sccache stats and save follow the last compiling step");
    assert_eq!(position("sccache stats"), last_compile + 1);
    assert!(save < position("Run portable agent + automation smoke selection (browser-free)"));
    assert!(windows[save..].iter().all(|step| step["run"].as_str().is_none_or(|run| !run.contains("cargo build") && !run.contains("cargo check"))));
    let linux = workflow["jobs"]["rust_checks"]["steps"].as_sequence().unwrap();
    let full = linux.iter().find(|step| step["run"].as_str().is_some_and(|run| run.contains("cargo nextest run"))).unwrap();
    assert!(full["run"].as_str().unwrap().contains("--lib --bins --tests"));
}

#[test]
fn smoke_job_caches_the_headless_browser_per_playwright_version() {
    let workflow: serde_yaml_ng::Value = serde_yaml_ng::from_str(include_str!("../../../.github/workflows/ci.yml")).unwrap();
    let steps = workflow["jobs"]["smoke_tests"]["steps"].as_sequence().unwrap();
    let step = |name: &str| steps.iter().find(|step| step["name"].as_str() == Some(name)).unwrap_or_else(|| panic!("smoke_tests is missing step {name:?}"));
    let cache = step("Restore Playwright browsers");
    assert_eq!(action(cache), Some("actions/cache/restore"));
    assert_eq!(cache["with"]["path"].as_str(), Some("~/.cache/ms-playwright"));
    assert!(cache["with"]["key"].as_str().unwrap().contains("steps.playwright_version.outputs.version"));
    // Saved right after the download, so a failing smoke run keeps the cache.
    let save = step("Save Playwright browsers");
    assert_eq!(action(save), Some("actions/cache/save"));
    assert_eq!(save["with"]["key"].as_str(), Some("${{ steps.playwright_cache.outputs.cache-primary-key }}"));
    let position = |name: &str| steps.iter().position(|s| s["name"].as_str() == Some(name));
    assert!(position("Save Playwright browsers") < position("Run smoke suite"));
    let install = step("Install Playwright browser");
    assert_eq!(install["if"].as_str(), Some("steps.playwright_cache.outputs.cache-hit != 'true'"));
    assert!(install["run"].as_str().unwrap().contains("--only-shell"));
    assert!(step("Install Playwright system dependencies")["run"].as_str().unwrap().contains("install-deps"));
}

#[test]
fn ui_job_typechecks_lints_and_format_checks_the_frontend() {
    let workflow: serde_yaml_ng::Value = serde_yaml_ng::from_str(include_str!("../../../.github/workflows/ci.yml")).unwrap();
    let runs: Vec<&str> = workflow["jobs"]["ui_tests"]["steps"].as_sequence().unwrap().iter().filter_map(|step| step["run"].as_str()).collect();
    for (script, purpose) in [
        ("npm run lint:frontend", "the vue-tsc and smoke typecheck"),
        ("npm run lint:js", "oxlint and ESLint"),
        ("npm run fmt:js:check", "the Prettier check"),
        ("npm run test:hooks", "the git hook tests"),
    ] {
        assert!(runs.iter().any(|run| run.contains(script)), "ui_tests must run {purpose}: {runs:?}");
    }
}

/// Action name of a step's `uses:` reference, without the pinned revision.
fn action(step: &serde_yaml_ng::Value) -> Option<&str> {
    step["uses"].as_str().and_then(|uses| uses.split('@').next())
}

#[test]
fn every_workflow_action_is_pinned_to_a_commit_sha() {
    let workflows = [
        ("ci.yml", include_str!("../../../.github/workflows/ci.yml")),
        ("codeql.yml", include_str!("../../../.github/workflows/codeql.yml")),
        ("coverage.yml", include_str!("../../../.github/workflows/coverage.yml")),
        ("homebrew-verify.yml", include_str!("../../../.github/workflows/homebrew-verify.yml")),
        ("performance.yml", include_str!("../../../.github/workflows/performance.yml")),
        ("release.yml", include_str!("../../../.github/workflows/release.yml")),
        ("scoop-verify.yml", include_str!("../../../.github/workflows/scoop-verify.yml")),
    ];
    for (name, source) in workflows {
        let workflow: serde_yaml_ng::Value = serde_yaml_ng::from_str(source).unwrap();
        for (job_name, job) in workflow["jobs"].as_mapping().unwrap() {
            for step in job["steps"].as_sequence().into_iter().flatten() {
                let Some(uses) = step["uses"].as_str() else {
                    continue;
                };
                if uses.starts_with("./") {
                    continue;
                }
                let revision = uses.split_once('@').map(|(_, rev)| rev).unwrap_or("");
                assert!(
                    revision.len() == 40 && revision.chars().all(|c| c.is_ascii_hexdigit()),
                    "{name} job {job_name:?}: {uses} must be pinned to a full commit SHA"
                );
                // dtolnay/rust-toolchain derives the toolchain from its ref;
                // pinned to a SHA it needs the input explicitly.
                if action(step) == Some("dtolnay/rust-toolchain") {
                    assert!(step["with"]["toolchain"].as_str().is_some(), "{name} job {job_name:?}: pinned rust-toolchain needs a toolchain input");
                }
            }
        }
    }
}

#[test]
fn release_signing_stays_on_cosign_v2() {
    // The release signs with --output-signature/--output-certificate (.sig
    // and .pem assets); Cosign v3 needs --bundle instead, so the installer
    // must not fall back to its default Cosign version (DEV-171).
    let workflow: serde_yaml_ng::Value = serde_yaml_ng::from_str(include_str!("../../../.github/workflows/release.yml")).unwrap();
    let installers: Vec<&serde_yaml_ng::Value> = workflow["jobs"]
        .as_mapping()
        .unwrap()
        .values()
        .flat_map(|job| job["steps"].as_sequence().into_iter().flatten())
        .filter(|step| action(step) == Some("sigstore/cosign-installer"))
        .collect();
    assert!(!installers.is_empty(), "release.yml installs cosign");
    for step in installers {
        let release = step["with"]["cosign-release"].as_str().unwrap_or("");
        assert!(release.starts_with("v2."), "cosign-release must pin the v2 line, got {release:?}");
    }
}

/// DEV-493: the path filters of ci.yml's `changes` job and the jobs each push
/// runs: `jobs_for(path)` names the jobs a push changing only `path` starts.
struct PathFilters {
    outputs: Vec<(String, regex::Regex)>,
    all: regex::Regex,
    jobs: Vec<(String, Vec<String>)>,
}

impl PathFilters {
    fn load() -> Self {
        let workflow: serde_yaml_ng::Value = serde_yaml_ng::from_str(include_str!("../../../.github/workflows/ci.yml")).unwrap();
        let classify = workflow["jobs"]["changes"]["steps"]
            .as_sequence()
            .unwrap()
            .iter()
            .find(|step| step["id"].as_str() == Some("paths"))
            .expect("changes job classifies paths")["run"]
            .as_str()
            .unwrap();
        let pattern = |name: &str| {
            let pattern = classify.split(&format!("{name}=$(any '")).nth(1).and_then(|rest| rest.split("')").next()).expect(name);
            regex::Regex::new(pattern).unwrap()
        };
        let outputs = workflow["jobs"]["changes"]["outputs"]
            .as_mapping()
            .unwrap()
            .keys()
            .map(|name| name.as_str().unwrap().to_string())
            .map(|name| {
                let regex = pattern(&name);
                (name, regex)
            })
            .collect();
        let condition = regex::Regex::new(r"^needs\.changes\.outputs\.(\w+) == 'true'$").unwrap();
        let jobs = workflow["jobs"]
            .as_mapping()
            .unwrap()
            .iter()
            .filter(|(name, _)| name.as_str() != Some("changes"))
            .map(|(name, job)| {
                let when = job["if"].as_str().unwrap_or_else(|| panic!("job {name:?} has no path condition"));
                let needs = when
                    .split("||")
                    .map(|part| condition.captures(part.trim()).unwrap_or_else(|| panic!("unexpected condition {part:?}"))[1].to_string())
                    .collect();
                (name.as_str().unwrap().to_string(), needs)
            })
            .collect();
        Self { outputs, all: pattern("all"), jobs }
    }

    fn jobs_for(&self, path: &str) -> Vec<&str> {
        let all = self.all.is_match(path);
        let set: Vec<&str> = self.outputs.iter().filter(|(_, regex)| all || regex.is_match(path)).map(|(name, _)| name.as_str()).collect();
        self.jobs.iter().filter(|(_, needs)| needs.iter().any(|need| set.contains(&need.as_str()))).map(|(name, _)| name.as_str()).collect()
    }
}

/// Every file under `dirs` (relative to the repository root) whose extension is
/// in `extensions`, skipping dependencies, build output and dot directories.
fn repository_files(dirs: &[&str], extensions: &[&str], skip: &[&str]) -> Vec<std::path::PathBuf> {
    let root = std::path::Path::new(env!("REPO_ROOT"));
    let mut pending: Vec<_> = dirs.iter().map(|dir| root.join(dir)).collect();
    let mut files = Vec::new();
    while let Some(path) = pending.pop() {
        let name = path.file_name().unwrap().to_string_lossy();
        if path.is_dir() {
            if path == root || !(name.starts_with('.') || ["node_modules", "target"].contains(&name.as_ref()) || skip.contains(&name.as_ref())) {
                pending.extend(std::fs::read_dir(&path).unwrap().map(|entry| entry.unwrap().path()));
            }
        } else if path.extension().is_some_and(|ext| extensions.contains(&ext.to_string_lossy().as_ref())) {
            files.push(path);
        }
    }
    files
}

/// Path-filtered jobs must still run for every repository file a Rust test
/// reads, or a docs-only change could break a test that CI then skips.
#[test]
fn rust_path_filter_covers_the_repository_files_rust_tests_read() {
    let filters = PathFilters::load();
    let reads = regex::Regex::new(r#"include_str!\("([^"]+)"\)|REPO_ROOT"\)\)\.join\("([^"]+)"\)|CARGO_MANIFEST_DIR"\)\)\.join\("([^"]+)"\)"#).unwrap();
    let root = std::path::Path::new(env!("REPO_ROOT")).canonicalize().unwrap();
    let mut checked = 0;
    for path in repository_files(&["src", "tests", "crates"], &["rs"], &[]) {
        // CARGO_MANIFEST_DIR is the directory of the package the file belongs to.
        let package = path.ancestors().find(|dir| dir.join("Cargo.toml").is_file()).unwrap();
        for capture in reads.captures_iter(&std::fs::read_to_string(&path).unwrap()) {
            let target = match (capture.get(1), capture.get(2), capture.get(3)) {
                (Some(relative), _, _) => path.parent().unwrap().join(relative.as_str()),
                (_, Some(relative), _) => root.join(relative.as_str()),
                (_, _, Some(relative)) => package.join(relative.as_str()),
                _ => continue,
            };
            let Ok(target) = target.canonicalize() else { continue };
            if target.is_dir() {
                // A directory read depends on the Rust sources it enumerates.
                let directory = target.strip_prefix(&root).unwrap().to_str().unwrap();
                for source in repository_files(&[directory], &["rs"], &[]) {
                    let relative = source.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
                    assert!(filters.jobs_for(&relative).contains(&"rust_checks"), "directory reader requires {relative}");
                }
                continue;
            }
            let relative = target.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
            checked += 1;
            assert!(
                filters.jobs_for(&relative).contains(&"rust_checks"),
                "{} reads {relative}, which ci.yml's Rust path filter does not match",
                path.display()
            );
        }
    }
    assert!(checked > 10, "found only {checked} repository files read by Rust sources");
}

/// The UI unit test job is the only one that typechecks, lints and formats
/// the TypeScript and JavaScript sources (smoke/ and packaging/npm/ included),
/// so a change to any of them must start it.
#[test]
fn ui_job_runs_for_every_typescript_and_javascript_file_it_checks() {
    let filters = PathFilters::load();
    let root = std::path::Path::new(env!("REPO_ROOT"));
    // The same directories .oxlintrc.json ignores.
    let files = repository_files(&["."], &["ts", "mts", "cts", "vue", "js", "mjs", "cjs"], &["docs", "site"]);
    assert!(files.iter().any(|path| path.starts_with(root.join("smoke"))), "no smoke sources found");
    for path in &files {
        let relative = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
        assert!(filters.jobs_for(&relative).contains(&"ui_tests"), "a change to {relative} must run ui_tests");
    }
    for config in
        [".oxlintrc.json", "oxlintrc.standard.json", ".prettierrc.json", ".prettierignore", ".editorconfig", "eslint.config.mjs", "smoke/tsconfig.json"]
    {
        assert!(filters.jobs_for(config).contains(&"ui_tests"), "a change to {config} must run ui_tests");
    }
}

#[test]
fn path_filters_pick_the_jobs_each_kind_of_change_needs() {
    let filters = PathFilters::load();
    let every_job: Vec<&str> = filters.jobs.iter().map(|(name, _)| name.as_str()).collect();
    for (path, expected) in [
        ("docs/developers/testing.md", vec![]),
        (".tasks/DEV/493.yml", vec![]),
        ("view/components/TaskList.vue", vec!["build_artifacts", "ui_tests", "smoke_tests"]),
        ("smoke/tests/ui.spec.ts", vec!["build_artifacts", "ui_tests", "smoke_tests", "windows_checks"]),
        ("scripts/release.mjs", vec!["ui_tests", "windows_checks"]),
        ("src/main.rs", vec!["build_artifacts", "rust_checks", "smoke_tests", "windows_checks", "release_targets", "security"]),
        // The workspace crates (DEV-497).
        ("crates/lotar-core/src/lib.rs", vec!["build_artifacts", "rust_checks", "smoke_tests", "windows_checks", "release_targets", "security"]),
        ("crates/lotar-lib/src/lib.rs", vec!["build_artifacts", "rust_checks", "smoke_tests", "windows_checks", "release_targets", "security"]),
        ("crates/lotar-web-assets/build.rs", vec!["build_artifacts", "rust_checks", "smoke_tests", "windows_checks", "release_targets", "security"]),
        (".github/workflows/ci.yml", every_job.clone()),
        ("package.json", every_job.clone()),
    ] {
        let mut actual = filters.jobs_for(path);
        let mut expected = expected;
        actual.sort_unstable();
        expected.sort_unstable();
        assert_eq!(actual, expected, "jobs for a change to {path}");
    }
}

/// DEV-1105: a newer push cancels the older run, so a push diffs from the
/// last commit with a successful QA run, not from the previous push. Runs the
/// `Classify changed paths` script against a temporary repository, with a
/// fake `gh` that lists the successful runs.
#[cfg(unix)]
#[test]
fn a_push_runs_the_jobs_of_earlier_pushes_whose_runs_were_cancelled() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    let workflow: serde_yaml_ng::Value = serde_yaml_ng::from_str(include_str!("../../../.github/workflows/ci.yml")).unwrap();
    let changes = &workflow["jobs"]["changes"];
    assert_eq!(changes["permissions"]["actions"].as_str(), Some("read"), "the changes job lists the workflow's runs");
    let step = changes["steps"].as_sequence().unwrap().iter().find(|step| step["id"].as_str() == Some("paths")).unwrap();
    let script = step["run"].as_str().unwrap();
    let env = serde_yaml_ng::to_string(&step["env"]).unwrap();
    assert!(!env.contains("event.before"), "the previous push is no base: {env}");

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    let commit = |path: &str| {
        let file = repo.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, path).unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", path]);
        git(&["rev-parse", "HEAD"])
    };
    git(&["init", "-q"]);
    let green = commit("docs/readme.md");
    let cancelled = commit("src/main.rs");
    let head = commit("scripts/release.mjs");

    // Prints the commits with a successful run, newest first; fails when there are none.
    let gh = bin.join("gh");
    std::fs::write(&gh, "#!/bin/sh\n[ -n \"$FAKE_RUNS\" ] || exit 1\nprintf '%s\\n' $FAKE_RUNS\n").unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();

    let classify = |successful: &[&str], git_ref: &str| {
        let output = dir.path().join("output");
        std::fs::write(&output, "").unwrap();
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let out = Command::new("bash")
            .args(["-c", script])
            .current_dir(&repo)
            .env("PATH", path)
            .env("FAKE_RUNS", successful.join(" "))
            .env("PR_BASE", "")
            .env("BRANCH", "main")
            .env("GH_TOKEN", "token")
            .env("GITHUB_REPOSITORY", "owner/repo")
            .env("GITHUB_REF", git_ref)
            .env("GITHUB_SHA", &head)
            .env("GITHUB_OUTPUT", &output)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let outputs = std::fs::read_to_string(&output).unwrap();
        outputs.lines().filter_map(|line| line.strip_suffix("=true")).map(str::to_string).collect::<Vec<_>>()
    };

    // The src/ push's run was cancelled: the scripts/ push still runs Rust.
    assert_eq!(classify(&[&green], "refs/heads/main"), ["rust", "node"]);
    // Had it succeeded, only the scripts/ change is new.
    assert_eq!(classify(&[&cancelled, &green], "refs/heads/main"), ["node"]);
    // A re-run of this commit's own green run repeats its jobs instead of skipping them all.
    assert_eq!(classify(&[&head, &cancelled, &green], "refs/heads/main"), ["node"]);
    // A successful run of a commit off this history is no base.
    assert_eq!(classify(&["0123456789abcdef0123456789abcdef01234567", &green], "refs/heads/main"), ["rust", "node"]);
    // No successful run found, or the API fails: every job runs.
    assert_eq!(classify(&[], "refs/heads/main"), ["rust", "web", "node", "smoke"]);
    // A merge check runs every job.
    assert_eq!(classify(&[&cancelled], "refs/heads/merge/DEV-1"), ["rust", "web", "node", "smoke"]);
}
