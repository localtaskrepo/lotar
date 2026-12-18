use predicates::prelude::*;
use tempfile::TempDir;

use crate::common;
use common::env_mutex::EnvVarGuard;

use lotar::api_types::TaskCreate;
use lotar::services::task_service::TaskService;
use lotar::storage::manager::Storage;
use lotar::utils::paths;

fn write_minimal_config(tasks_dir: &std::path::Path) {
    let content = r#"default.project: TEST
issue.states: [Todo, InProgress, Done]
issue.types: [Feature, Bug, Chore]
issue.priorities: [Low, Medium, High]
"#;
    std::fs::write(paths::global_config_path(tasks_dir), content).unwrap();
}

/// Tests that need a real Git repository (see `common::require_git`).
/// The `git_required` module path is what the gitless nextest profile
/// excludes when the runtime Git capability probe fails (DEV-79).
mod git_required {
    use super::*;

    #[test]
    fn task_reference_add_and_remove_link_file_and_code() {
        crate::common::require_git();
        let temp = TempDir::new().unwrap();

        // Make this temp dir look like a git repo so code/file references can resolve.
        std::fs::create_dir_all(temp.path().join(".git")).unwrap();
        std::fs::create_dir_all(temp.path().join("src")).unwrap();
        std::fs::write(temp.path().join("src/example.rs"), "fn main() {}\n").unwrap();

        let tasks_dir = temp.path().join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        write_minimal_config(&tasks_dir);

        let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());

        // Create a task with a known ID.
        let mut storage = Storage::new(&tasks_dir.clone());
        let created =
            TaskService::create(&mut storage, TaskCreate { title: "Reference CLI".to_string(), project: Some("TEST".to_string()), ..TaskCreate::default() })
                .expect("create task");

        // Add link reference
        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(temp.path())
            .args(["task", "reference", "add", "link", &created.id, "https://example.com"])
            .assert()
            .success()
            .stdout(predicate::str::contains("reference updated"));

        // Add file reference
        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(temp.path()).args(["task", "reference", "add", "file", &created.id, "src/example.rs"]).assert().success();

        // Add code reference
        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(temp.path()).args(["task", "reference", "add", "code", &created.id, "src/example.rs#1"]).assert().success();

        // Verify persisted
        let storage = Storage::new(&tasks_dir.clone());
        let task = storage.get(&created.id, "TEST").expect("task should exist");
        assert!(task.references.iter().any(|r| r.link.as_deref() == Some("https://example.com")));
        assert!(task.references.iter().any(|r| r.file.as_deref() == Some("src/example.rs")));
        assert!(task.references.iter().any(|r| r.code.as_deref() == Some("src/example.rs#1")));

        // Remove code reference
        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(temp.path()).args(["task", "reference", "remove", "code", &created.id, "src/example.rs#1"]).assert().success();

        // Remove file reference
        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(temp.path()).args(["task", "reference", "remove", "file", &created.id, "src/example.rs"]).assert().success();

        // Remove link reference
        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(temp.path()).args(["task", "reference", "remove", "link", &created.id, "https://example.com"]).assert().success();

        // Verify removed
        let storage = Storage::new(&tasks_dir);
        let task = storage.get(&created.id, "TEST").expect("task should exist");
        assert!(!task.references.iter().any(|r| r.link.as_deref() == Some("https://example.com")));
        assert!(!task.references.iter().any(|r| r.file.as_deref() == Some("src/example.rs")));
        assert!(!task.references.iter().any(|r| r.code.as_deref() == Some("src/example.rs#1")));
    }
}

#[test]
fn task_reference_add_and_remove_attachment_kind() {
    // Managed attachment references never resolve the repository root, so
    // this contract test runs even in sandboxes without `.git` markers.
    let temp = TempDir::new().unwrap();

    let _ = std::fs::create_dir_all(temp.path().join(".git"));

    let tasks_dir = temp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    write_minimal_config(&tasks_dir);

    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());

    let mut storage = Storage::new(&tasks_dir.clone());
    let created =
        TaskService::create(&mut storage, TaskCreate { title: "Attachment CLI".to_string(), project: Some("TEST".to_string()), ..TaskCreate::default() })
            .expect("create task");

    // Seed a managed blob in the store the way an upload would.
    let store_root = tasks_dir.join("@attachments");
    let (stored_name, created_blob) =
        lotar::services::attachment_service::AttachmentService::store_bytes(&store_root, "evidence.txt", b"cli-attachment-blob").expect("store blob");
    assert!(created_blob);

    // Add managed attachment reference.
    let mut cmd = crate::common::lotar_cmd().unwrap();
    cmd.current_dir(temp.path())
        .args(["task", "reference", "add", "attachment", &created.id, &stored_name])
        .assert()
        .success()
        .stdout(predicate::str::contains("reference updated"));

    let storage = Storage::new(&tasks_dir.clone());
    let task = storage.get(&created.id, "TEST").expect("task should exist");
    assert!(
        task.references.iter().any(|r| r.attachment.as_deref() == Some(stored_name.as_str())),
        "attachment kind writes the typed attachment key: {:?}",
        task.references
    );

    // Remove detaches the reference without deleting the blob.
    let mut cmd = crate::common::lotar_cmd().unwrap();
    cmd.current_dir(temp.path())
        .args(["task", "reference", "remove", "attachment", &created.id, &stored_name])
        .assert()
        .success()
        .stdout(predicate::str::contains("reference updated"));

    let storage = Storage::new(&tasks_dir.clone());
    let task = storage.get(&created.id, "TEST").expect("task should exist");
    assert!(task.references.iter().all(|r| r.attachment.as_deref() != Some(stored_name.as_str())));
    assert!(store_root.join(&stored_name).exists(), "CLI attachment detach is reference-only; the blob stays");

    // Adding an unknown blob fails closed.
    let mut cmd = crate::common::lotar_cmd().unwrap();
    cmd.current_dir(temp.path())
        .args(["task", "reference", "add", "attachment", &created.id, "missing.0123456789abcdef0123456789abcdef.txt"])
        .assert()
        .failure();
}

/// `reference add upload` stores a local file in the task project's
/// attachments store and attaches it (DEV-224): one stored copy per identical
/// file, the project's own `attachments.dir`, and nothing stored for an
/// unknown task.
#[test]
fn task_reference_upload_stores_and_attaches_a_local_file() {
    let temp = TempDir::new().unwrap();
    let tasks_dir = temp.path().join(".tasks");
    std::fs::create_dir_all(tasks_dir.join("TEST")).unwrap();
    write_minimal_config(&tasks_dir);
    // The project keeps its attachments inside its own folder.
    std::fs::write(tasks_dir.join("TEST").join("config.yml"), "attachments:\n  dir: TEST/@attachments\n").unwrap();
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());

    let mut storage = Storage::new(&tasks_dir.clone());
    let created = TaskService::create(&mut storage, TaskCreate { title: "Upload CLI".to_string(), project: Some("TEST".to_string()), ..TaskCreate::default() })
        .expect("create task");

    let shot = temp.path().join("board header.txt");
    std::fs::write(&shot, b"snippet-bytes").unwrap();
    let upload = |id: &str| {
        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(temp.path()).args(["task", "reference", "add", "upload", id, shot.to_str().unwrap()]);
        cmd
    };

    upload(&created.id).assert().success().stdout(predicate::str::contains("Stored as board-header.")).stdout(predicate::str::contains("reference updated"));
    let store = tasks_dir.join("TEST").join("@attachments");
    let stored: Vec<String> =
        std::fs::read_dir(&store).unwrap().filter_map(|entry| entry.ok()?.file_name().into_string().ok()).filter(|name| !name.starts_with('.')).collect();
    assert_eq!(stored.len(), 1, "one stored file: {stored:?}");
    // The output carries the link to paste into a comment (DEV-1442).
    let output = upload(&created.id).output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains(&format!("Link it in a comment or description: [board header](attachment:{})", stored[0])), "{stdout}");
    let task = Storage::new(&tasks_dir.clone()).get(&created.id, "TEST").expect("task should exist");
    assert!(task.references.iter().any(|r| r.attachment.as_deref() == Some(stored[0].as_str())), "the task references the stored file: {:?}", task.references);

    // Uploading the same file again keeps one copy and one reference.
    upload(&created.id).assert().success().stdout(predicate::str::contains("already in desired state"));
    assert_eq!(std::fs::read_dir(&store).unwrap().filter(|entry| entry.as_ref().is_ok_and(|e| !e.file_name().to_string_lossy().starts_with('.'))).count(), 1);

    // An unknown task stores nothing new.
    upload("TEST-99").assert().failure();
    let missing = temp.path().join("missing.png");
    let mut cmd = crate::common::lotar_cmd().unwrap();
    cmd.current_dir(temp.path())
        .args(["task", "reference", "add", "upload", &created.id, missing.to_str().unwrap()])
        .assert()
        .failure()
        .stderr(predicate::str::contains("Cannot read"));
}

/// A byte-identical file uploaded under another name keeps that name
/// (DEV-1439): `show` lists both, the content is stored once, and
/// `--replace` or `reference remove attachment` on one name leaves the
/// other name and its file in place.
#[test]
fn task_reference_upload_of_identical_content_keeps_each_name() {
    let temp = TempDir::new().unwrap();
    let tasks_dir = temp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    write_minimal_config(&tasks_dir);
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());

    let mut storage = Storage::new(&tasks_dir.clone());
    let created =
        TaskService::create(&mut storage, TaskCreate { title: "Identical shots".to_string(), project: Some("TEST".to_string()), ..TaskCreate::default() })
            .expect("create task");

    let lotar = || {
        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(temp.path());
        cmd
    };
    let upload = |file: &str, bytes: &[u8], replace: &[&str]| {
        let path = temp.path().join(file);
        std::fs::write(&path, bytes).unwrap();
        let mut cmd = lotar();
        cmd.args(["task", "reference", "add", "upload", &created.id, path.to_str().unwrap()]);
        for name in replace {
            cmd.args(["--replace", name]);
        }
        cmd
    };
    let attachments = || -> Vec<String> {
        let task = Storage::new(&tasks_dir.clone()).get(&created.id, "TEST").expect("task should exist");
        task.references.iter().filter_map(|r| r.attachment.clone()).collect()
    };
    let store = tasks_dir.join("@attachments");
    let blobs = || -> Vec<String> {
        std::fs::read_dir(&store).unwrap().filter_map(|entry| entry.ok()?.file_name().into_string().ok()).filter(|name| !name.starts_with('.')).collect()
    };

    upload("before-1920.txt", b"same-view", &[]).assert().success();
    upload("before-1440.txt", b"same-view", &[])
        .assert()
        .success()
        .stdout(predicate::str::contains("Stored as before-1440."))
        .stdout(predicate::str::contains("reference updated"));
    let names = attachments();
    assert_eq!(names.len(), 2, "both names are listed: {names:?}");
    assert!(names[0].starts_with("before-1920.") && names[1].starts_with("before-1440."), "{names:?}");
    assert_eq!(blobs().len(), 1, "the content is stored once: {:?}", blobs());

    // The same file under the same name again is a no-op.
    upload("before-1440.txt", b"same-view", &[]).assert().success().stdout(predicate::str::contains("already in desired state"));
    assert_eq!(attachments(), names);

    let show = lotar().args(["show", &created.id]).output().unwrap();
    let shown = String::from_utf8_lossy(&show.stdout);
    assert!(shown.contains(&names[0]) && shown.contains(&names[1]), "show lists both names: {shown}");

    // Replacing the name that owns the file keeps that file for the other.
    upload("after-1920.txt", b"new-view", &[&names[0]]).assert().success();
    let after = attachments();
    assert_eq!(after.len(), 2);
    assert!(after[0].starts_with("after-1920.") && after[1] == names[1], "{after:?}");
    assert_eq!(blobs().len(), 2, "{:?}", blobs());
    let resp = lotar().args(["task", "reference", "remove", "attachment", &created.id, &names[1]]).assert().success();
    resp.stdout(predicate::str::contains("reference updated"));
    assert_eq!(attachments(), vec![after[0].clone()]);
    assert!(blobs().iter().any(|blob| blob.starts_with("before-1920.")), "remove only detaches: {:?}", blobs());
}

/// `reference add upload --replace` swaps a reworked screenshot in place of
/// the one it supersedes (DEV-1285): the new file takes the old one's slot,
/// so a replaced cover stays the cover, the old reference is detached, and a
/// name the task doesn't carry stores nothing.
#[test]
fn task_reference_upload_replace_takes_the_old_attachment_slot() {
    let temp = TempDir::new().unwrap();
    let tasks_dir = temp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    write_minimal_config(&tasks_dir);
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());

    let mut storage = Storage::new(&tasks_dir.clone());
    let created =
        TaskService::create(&mut storage, TaskCreate { title: "Replace CLI".to_string(), project: Some("TEST".to_string()), ..TaskCreate::default() })
            .expect("create task");

    let upload = |file: &str, bytes: &[u8], replace: &[&str]| {
        let path = temp.path().join(file);
        std::fs::write(&path, bytes).unwrap();
        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(temp.path()).args(["--format", "json", "task", "reference", "add", "upload", &created.id, path.to_str().unwrap()]);
        for name in replace {
            cmd.args(["--replace", name]);
        }
        cmd
    };
    let stored_name = |output: &[u8]| -> String {
        let payload: serde_json::Value = serde_json::from_slice(output).expect("json output");
        payload["value"].as_str().expect("stored name").to_string()
    };
    let attachments = || -> Vec<String> {
        let task = Storage::new(&tasks_dir.clone()).get(&created.id, "TEST").expect("task should exist");
        task.references.iter().filter_map(|r| r.attachment.clone()).collect()
    };

    let first = stored_name(&upload("after-board.txt", b"board-v1", &[]).assert().success().get_output().stdout);
    let second = stored_name(&upload("after-list.txt", b"list-v1", &[]).assert().success().get_output().stdout);
    assert_eq!(attachments(), vec![first.clone(), second.clone()]);

    // The rework replaces the first (cover) screenshot.
    let reworked = stored_name(&upload("after-v2-board.txt", b"board-v2", &[&first]).assert().success().get_output().stdout);
    assert_eq!(attachments(), vec![reworked.clone(), second.clone()], "the replacement takes the old slot");

    // A name the task doesn't carry fails and stores nothing.
    let store = tasks_dir.join("@attachments");
    let blobs = || std::fs::read_dir(&store).unwrap().filter(|entry| entry.as_ref().is_ok_and(|e| !e.file_name().to_string_lossy().starts_with('.'))).count();
    let before = blobs();
    upload("after-v3-board.txt", b"board-v3", &[&first]).assert().failure().stderr(predicate::str::contains("no attachment"));
    assert_eq!(blobs(), before, "nothing stored for a refused replace");
    assert_eq!(attachments(), vec![reworked, second]);
}
