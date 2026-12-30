use predicates::prelude::*;
use tempfile::TempDir;

use crate::common;
use common::env_mutex::EnvVarGuard;

use crate::common::write_minimal_config;
use lotar::api_types::TaskCreate;
use lotar::services::task_service::TaskService;
use lotar::storage::manager::Storage;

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
        write_minimal_config(&tasks_dir, "TEST", "");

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

/// DEV-1958: a script link can't be added; one already in a ticket file loads, prints and can be removed.
#[test]
fn task_reference_script_link_is_refused_but_a_stored_one_shows() {
    let temp = TempDir::new().unwrap();
    let tasks_dir = temp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    write_minimal_config(&tasks_dir, "TEST", "");
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    let mut storage = Storage::new(&tasks_dir);
    let id = TaskService::create(&mut storage, TaskCreate { title: "Script link".to_string(), project: Some("TEST".to_string()), ..TaskCreate::default() })
        .expect("create task")
        .id;

    let run = |args: &[&str]| crate::common::lotar_cmd().unwrap().current_dir(temp.path()).args(args).assert();
    run(&["task", "reference", "add", "link", &id, "java\tscript:alert(1)"]).failure().stderr(predicate::str::contains("protocol is not allowed"));

    let file = tasks_dir.join("TEST/1.yml");
    let yaml = std::fs::read_to_string(&file).unwrap();
    assert!(!yaml.contains("references:"), "{yaml}");
    std::fs::write(&file, format!("{yaml}references:\n- link: javascript:alert(1)\n")).unwrap();

    run(&["show", &id]).success().stdout(predicate::str::contains("link: javascript:alert(1)"));
    run(&["task", "reference", "remove", "link", &id, "javascript:alert(1)"]).success();
    assert!(Storage::new(&tasks_dir).get(&id, "TEST").unwrap().references.is_empty());
}

#[test]
fn task_reference_add_and_remove_attachment_kind() {
    // Managed attachment references never resolve the repository root, so
    // this contract test runs even in sandboxes without `.git` markers.
    let temp = TempDir::new().unwrap();

    let _ = std::fs::create_dir_all(temp.path().join(".git"));

    let tasks_dir = temp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    write_minimal_config(&tasks_dir, "TEST", "");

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
    write_minimal_config(&tasks_dir, "TEST", "");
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
    write_minimal_config(&tasks_dir, "TEST", "");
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

/// A file name without plain letters keeps its extension, so the suggested
/// Markdown shows an image as a picture (DEV-2419).
#[test]
fn task_reference_upload_suggests_a_picture_for_a_non_latin_image_name() {
    let temp = TempDir::new().unwrap();
    let tasks_dir = temp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    write_minimal_config(&tasks_dir, "TEST", "");
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());

    let mut storage = Storage::new(&tasks_dir.clone());
    let created = TaskService::create(&mut storage, TaskCreate { title: "Screenshot".to_string(), project: Some("TEST".to_string()), ..TaskCreate::default() })
        .expect("create task");

    std::fs::write(temp.path().join("画面.png"), b"shot").unwrap();
    crate::common::lotar_cmd()
        .unwrap()
        .current_dir(temp.path())
        .args(["task", "reference", "add", "upload", &created.id, "画面.png"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Stored as file."))
        .stdout(predicate::str::contains("![画面](attachment:file."))
        .stdout(predicate::str::contains(".png)"));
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
    write_minimal_config(&tasks_dir, "TEST", "");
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

/// `reference add upload` with several files (DEV-1598): all are attached in
/// the order given with one history entry, a file already attached is no
/// error, and one bad file stores and attaches nothing.
#[test]
fn task_reference_upload_attaches_several_files_at_once() {
    let temp = TempDir::new().unwrap();
    let tasks_dir = temp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    write_minimal_config(&tasks_dir, "TEST", "attachments:\n  max_upload_mb: 1\n");
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());

    let mut storage = Storage::new(&tasks_dir.clone());
    let created =
        TaskService::create(&mut storage, TaskCreate { title: "Several files".to_string(), project: Some("TEST".to_string()), ..TaskCreate::default() })
            .expect("create task");

    for (file, bytes) in [("b.txt", "bee"), ("a.txt", "ay"), ("twin.txt", "bee"), ("c.txt", "sea"), ("d.txt", "dee")] {
        std::fs::write(temp.path().join(file), bytes).unwrap();
    }
    std::fs::write(temp.path().join("big.bin"), vec![0u8; 1024 * 1024 + 1]).unwrap();
    std::fs::create_dir(temp.path().join("folder")).unwrap();

    let upload = |args: &[&str]| {
        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(temp.path()).args(["task", "reference", "add", "upload", &created.id]).args(args);
        cmd
    };
    let task = || Storage::new(&tasks_dir.clone()).get(&created.id, "TEST").expect("task should exist");
    let attachments = || -> Vec<String> { task().references.iter().filter_map(|r| r.attachment.clone()).collect() };
    let store = tasks_dir.join("@attachments");
    let blobs = || {
        std::fs::read_dir(&store).map_or(0, |entries| entries.filter(|e| e.as_ref().is_ok_and(|e| !e.file_name().to_string_lossy().starts_with('.'))).count())
    };

    // Every bad file is named with its reason, and the good one is not stored.
    let history = task().history.len();
    upload(&["a.txt", "missing.txt", "folder", "big.bin"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("3 of 4 files"))
        .stderr(predicate::str::contains("Cannot read 'missing.txt'"))
        .stderr(predicate::str::contains("'folder' is a folder"))
        .stderr(predicate::str::contains("'big.bin': Attachment too large"));
    assert_eq!((blobs(), attachments().len(), task().history.len()), (0, 0, history));

    // In the order given, identical content stored once, one history entry.
    let output = upload(&["b.txt", "a.txt", "twin.txt"]).assert().success().stdout(predicate::str::contains("Attached 3 files")).get_output().clone();
    let names = attachments();
    assert_eq!(names.iter().map(|name| name.split('.').next().unwrap()).collect::<Vec<_>>(), ["b", "a", "twin"]);
    assert_eq!((blobs(), task().history.len()), (2, history + 1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    for (name, caption) in names.iter().zip(["b", "a", "twin"]) {
        let line = format!("Stored as {name}: [{caption}](attachment:{name})");
        assert_eq!(stdout.lines().filter(|l| l.contains(&line)).count(), 1, "{line} in {stdout}");
    }

    // One already attached and one named twice: reported, no error.
    upload(&["a.txt", "c.txt", "c.txt"])
        .assert()
        .success()
        .stdout(predicate::str::contains(format!("Stored as {} (already attached)", names[1])))
        .stdout(predicate::str::contains("Attached 1 file, 2 already attached"));
    assert_eq!(attachments().len(), 4);

    let output = upload(&["a.txt", "d.txt", "--format", "json"]).assert().success().get_output().clone();
    let payload: serde_json::Value = serde_json::from_slice(&output.stdout).expect("json output");
    let last = attachments().pop().unwrap();
    assert_eq!(
        payload["files"],
        serde_json::json!([{"path": "a.txt", "value": names[1], "changed": false}, {"path": "d.txt", "value": last, "changed": true}])
    );
    assert_eq!(payload["changed"], true);

    // Nothing new: no write.
    let before = task().history.len();
    upload(&["a.txt", "b.txt"]).assert().success().stdout(predicate::str::contains("Attached 0 files, 2 already attached"));
    assert_eq!(task().history.len(), before);

    // --replace takes one file.
    upload(&["a.txt", "b.txt", "--replace", &names[0]]).assert().failure().stderr(predicate::str::contains("one at a time"));
    assert_eq!(attachments().len(), 5);
}
