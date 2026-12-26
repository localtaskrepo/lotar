use crate::common::cli::silent_in;
use jiff::civil::Date;
use lotar::utils::time;
use predicates::prelude::*;

#[test]
fn stats_tags_and_custom_field_snapshot() {
    let temp = crate::common::temp_dir();

    // Create tasks with tags and custom fields
    silent_in(&temp)
        .args(["task", "add", "T1", "--tag=infra", "--tag=build", "--field=product=bug"])
        .assert() // ID 1
        .success();
    silent_in(&temp).args(["task", "add", "T2", "--tag=infra", "--field=product=feature"]).assert().success();

    // Tags: infra=2, build=1
    silent_in(&temp)
        .args(["stats", "tags", "--global"])
        .assert() // project scope not required here
        .success()
        .stdout(predicate::str::contains("infra"))
        .stdout(predicate::str::contains("build"));

    // Also verify JSON output shape for tags
    silent_in(&temp)
        .args(["--format", "json", "stats", "tags", "--global"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"action\":\"stats.tags\""))
        .stdout(predicate::str::contains("infra"));

    // Custom field values: bug=1, feature=1
    silent_in(&temp)
        .args(["stats", "custom-field", "--field", "product", "--global"])
        .assert() // project scope not required here
        .success()
        .stdout(predicate::str::contains("bug"))
        .stdout(predicate::str::contains("feature"));

    // And JSON for custom field distribution
    silent_in(&temp)
        .args(["--format", "json", "stats", "custom-field", "--field", "product", "--global"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"action\":\"stats.custom.field\""))
        .stdout(predicate::str::contains("\"field\":\"product\""))
        .stdout(predicate::str::contains("bug"));

    // Custom keys should include product
    silent_in(&temp)
        .args(["--format", "json", "stats", "custom-keys", "--global"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"action\":\"stats.custom.keys\""))
        .stdout(predicate::str::contains("product"));
}

#[test]
fn stats_distribution_snapshot() {
    let temp = crate::common::temp_dir();

    // Add some tasks with tags and custom fields to populate fields
    silent_in(&temp).args(["task", "add", "D1", "--tag=ui", "--field=product=feature"]).assert().success();
    silent_in(&temp).args(["task", "add", "D2", "--tag=api", "--field=product=bug"]).assert().success();

    // By status (all default to TODO)
    silent_in(&temp)
        .args(["--format", "json", "stats", "distribution", "--field", "status"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"action\":\"stats.distribution\""))
        .stdout(predicate::str::contains("\"field\":\"status\""))
        .stdout(predicate::str::contains("\"Todo\""));

    // By tag should include our tags
    silent_in(&temp)
        .args(["stats", "distribution", "--field", "tag", "--global"])
        .assert()
        .success()
        .stdout(predicate::str::contains("ui"))
        .stdout(predicate::str::contains("api"));
}

#[test]
fn stats_due_buckets_snapshot() {
    let temp = crate::common::temp_dir();

    // Due buckets use the local calendar day, so the test must too.
    let today = time::local_today();
    let fmt = |d: Date| d.strftime("%Y-%m-%d").to_string();

    let overdue = fmt(today - time::days(1));
    let today_s = fmt(today);
    let week = fmt(today + time::days(3));
    let month = fmt(today + time::days(20));
    let later = fmt(today + time::days(40));

    // Create tasks with different due dates
    silent_in(&temp).args(["task", "add", "Overdue", "--due", &overdue]).assert().success();
    silent_in(&temp).args(["task", "add", "Today", "--due", &today_s]).assert().success();
    silent_in(&temp).args(["task", "add", "Week", "--due", &week]).assert().success();
    silent_in(&temp).args(["task", "add", "Month", "--due", &month]).assert().success();
    silent_in(&temp).args(["task", "add", "Later", "--due", &later]).assert().success();

    // The shared buckets (DEV-238): soon is the next 7 days, later the rest.
    let out = silent_in(&temp).args(["--format", "json", "stats", "due", "--global"]).assert().success();
    let v: serde_json::Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    let counts: std::collections::BTreeMap<String, u64> =
        v["items"].as_array().unwrap().iter().map(|i| (i["bucket"].as_str().unwrap().to_string(), i["count"].as_u64().unwrap())).collect();
    assert_eq!(counts, [("later", 2), ("overdue", 1), ("soon", 1), ("today", 1)].into_iter().map(|(k, n)| (k.to_string(), n)).collect());

    // --filter narrows the counted tasks with the web search syntax.
    let out = silent_in(&temp).args(["--format", "json", "stats", "due", "--global", "--filter", "Later"]).assert().success();
    let v: serde_json::Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    let total: u64 = v["items"].as_array().unwrap().iter().map(|i| i["count"].as_u64().unwrap()).sum();
    assert_eq!(total, 1);

    // The old week/month buckets are gone.
    silent_in(&temp).args(["stats", "due", "--buckets", "week"]).assert().failure().stderr(predicate::str::contains("Invalid bucket 'week'"));
}

#[test]
fn stats_due_overdue_threshold_snapshot() {
    let temp = crate::common::temp_dir();

    // Due buckets use the local calendar day, so the test must too.
    let today = time::local_today();
    let fmt = |d: Date| d.strftime("%Y-%m-%d").to_string();

    let overdue_1 = fmt(today - time::days(1));
    let overdue_10 = fmt(today - time::days(10));
    let future_1 = fmt(today + time::days(1));

    // Create tasks with due dates: 1d overdue, 10d overdue, 1d future
    silent_in(&temp).args(["task", "add", "A", "--due", &overdue_1]).assert().success();
    silent_in(&temp).args(["task", "add", "B", "--due", &overdue_10]).assert().success();
    silent_in(&temp).args(["task", "add", "C", "--due", &future_1]).assert().success();

    // Overdue only with 0d threshold should count both overdue tasks
    silent_in(&temp)
        .args(["--format", "json", "stats", "due", "--overdue", "--threshold", "0d", "--global"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"overdue_only\":true"))
        .stdout(predicate::str::contains("\"buckets\":\"overdue\""))
        .stdout(predicate::str::contains("overdue"));

    // Overdue only with 7d threshold should count only the 10d overdue
    silent_in(&temp)
        .args(["--format", "json", "stats", "due", "--overdue", "--threshold", "7d", "--global"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"overdue_only\":true"));
}

/// DEV-1889: `--threshold` takes a whole number of days or weeks. A negative
/// or overflowing age is an error, not a wrong count, and so is a threshold
/// without `--overdue`.
#[test]
fn stats_due_threshold_refuses_what_it_cannot_count() {
    let temp = crate::common::temp_dir();
    let overdue_10 = (time::local_today() - time::days(10)).strftime("%Y-%m-%d").to_string();
    silent_in(&temp).args(["task", "add", "A", "--due", &overdue_10]).assert().success();

    for (threshold, count) in [("0", 1), ("0d", 1), ("0w", 1), ("7d", 1), ("10D", 1), ("1w", 1), ("11d", 0), ("2w", 0)] {
        let out = silent_in(&temp).args(["--format", "json", "stats", "due", "--overdue", "--threshold", threshold, "--global"]).assert().success();
        let v: serde_json::Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
        assert_eq!(v["items"][0]["count"], count, "{threshold}: {v}");
    }

    for bad in ["-5d", "-1w", "9223372036854775807w", "4294967295w", "99999999999d", "7", "7h", ""] {
        let message = format!("Invalid threshold '{bad}'. Use Nd or Nw, e.g., 0d, 7d, 2w");
        let joined = format!("--threshold={bad}");
        silent_in(&temp).args(["stats", "due", "--overdue", &joined]).assert().failure().stderr(predicate::str::contains(&message));
        silent_in(&temp).args(["stats", "due", "--overdue", "--threshold", bad]).assert().failure().stderr(predicate::str::contains(&message));
    }

    silent_in(&temp).args(["stats", "due", "--threshold", "7d", "--global"]).assert().failure().stderr(predicate::str::contains("--overdue"));
}

// =============================================================================
// Effort-related snapshots (consolidated)
// =============================================================================

mod effort_unit {
    use serde_json::Value;

    #[test]
    fn stats_effort_respects_unit_flag() {
        let temp = crate::common::temp_dir();

        // Two tasks: 8h (1 day) and 2d (16h, 2 days)
        crate::common::lotar_cmd()
            .unwrap()
            .current_dir(temp.path())
            .env("LOTAR_TEST_SILENT", "1")
            .args(["task", "add", "T1", "--effort", "8h"]) // 1 day
            .assert()
            .success();
        crate::common::lotar_cmd()
            .unwrap()
            .current_dir(temp.path())
            .env("LOTAR_TEST_SILENT", "1")
            .args(["task", "add", "T2", "--effort", "2d"]) // 2 days
            .assert()
            .success();

        // Group by assignee (empty) and request days
        let out = crate::common::lotar_cmd()
            .unwrap()
            .current_dir(temp.path())
            .env("LOTAR_TEST_SILENT", "1")
            .args(["--format", "json", "stats", "effort", "--by", "assignee", "--unit", "days", "--global"]) // project-agnostic
            .output()
            .unwrap();
        assert!(out.status.success());
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["status"], "ok");
        assert_eq!(v["action"], "stats.effort");
        assert_eq!(v["unit"], "days");
        let items = v["items"].as_array().unwrap();
        assert!(!items.is_empty());
        // Single group (empty assignee), total should be 3.0 days
        let row = &items[0];
        assert_eq!(row["days"].as_f64().unwrap(), 3.0);
        // Hours remain available for sorting/reference
        assert_eq!(row["hours"].as_f64().unwrap(), 24.0);

        // Now request weeks
        let out2 = crate::common::lotar_cmd()
            .unwrap()
            .current_dir(temp.path())
            .env("LOTAR_TEST_SILENT", "1")
            .args(["--format", "json", "stats", "effort", "--by", "assignee", "--unit", "weeks", "--global"]) // project-agnostic
            .output()
            .unwrap();
        assert!(out2.status.success());
        let v2: Value = serde_json::from_slice(&out2.stdout).unwrap();
        assert_eq!(v2["unit"], "weeks");
        let items2 = v2["items"].as_array().unwrap();
        let row2 = &items2[0];
        assert!((row2["weeks"].as_f64().unwrap() - 0.6).abs() < 1e-9); // 24h / 40h = 0.6
    }
}

mod effort_points_auto_filters {
    use serde_json::Value;

    #[test]
    fn stats_effort_points_and_auto_and_filters() {
        let temp = crate::common::temp_dir();

        // Create three tasks with mixed effort and attributes
        // T1: hours, assignee @me, tag x
        crate::common::lotar_cmd()
            .unwrap()
            .current_dir(temp.path())
            .env("LOTAR_TEST_SILENT", "1")
            .args(["task", "add", "T1", "--assignee", "@me", "--tag", "x", "--effort", "1d 2h"]) // 10h
            .assert()
            .success();

        // T2: points, assignee @me, tag y
        crate::common::lotar_cmd()
            .unwrap()
            .current_dir(temp.path())
            .env("LOTAR_TEST_SILENT", "1")
            .args(["task", "add", "T2", "--assignee", "@me", "--tag", "y", "--effort", "5pt"]) // 5 points
            .assert()
            .success();

        // T3: hours, assignee @me, tag x
        crate::common::lotar_cmd()
            .unwrap()
            .current_dir(temp.path())
            .env("LOTAR_TEST_SILENT", "1")
            .args(["task", "add", "T3", "--assignee", "@me", "--tag", "x", "--effort", "8h"]) // 8h
            .assert()
            .success();

        // Points mode grouped by assignee
        let out_points = crate::common::lotar_cmd()
            .unwrap()
            .current_dir(temp.path())
            .env("LOTAR_TEST_SILENT", "1")
            .args(["--format", "json", "stats", "effort", "--by", "assignee", "--unit", "points", "--global"])
            .output()
            .unwrap();
        assert!(out_points.status.success());
        let v_points: Value = serde_json::from_slice(&out_points.stdout).unwrap();
        assert_eq!(v_points["unit"], "points");
        let items_p = v_points["items"].as_array().unwrap();
        // Expect a single entry for the resolved username with 5 points
        let mut seen_user = false;
        for r in items_p {
            let key = r["key"].as_str().unwrap_or("");
            if key == "mallox" {
                seen_user = true;
                assert_eq!(r["points"].as_f64().unwrap_or(0.0), 5.0);
            }
        }
        assert!(seen_user);

        // Auto mode grouped by tag with filter where assignee=@me, to only include T2 and T3
        let out_auto = crate::common::lotar_cmd()
            .unwrap()
            .current_dir(temp.path())
            .env("LOTAR_TEST_SILENT", "1")
            .args(["--format", "json", "stats", "effort", "--by", "tag", "--filter", "assignee:@me", "--unit", "auto", "--global"])
            .output()
            .unwrap();
        assert!(out_auto.status.success());
        let v_auto: Value = serde_json::from_slice(&out_auto.stdout).unwrap();
        assert_eq!(v_auto["unit"], "auto");
        let items_a = v_auto["items"].as_array().unwrap();
        // There should be two tag groups: x (from T3 hours) and y (from T2 points)
        let mut seen_x = false;
        let mut seen_y = false;
        for r in items_a {
            let key = r["key"].as_str().unwrap_or("");
            if key == "x" {
                seen_x = true;
                assert_eq!(r["hours"].as_f64().unwrap_or(0.0), 18.0); // sum of T1 (10h) and T3 (8h)
                assert_eq!(r["auto_unit"].as_str().unwrap(), "hours");
                assert!((r["auto_value"].as_f64().unwrap_or(0.0) - 18.0).abs() < 1e-9);
            }
            if key == "y" {
                seen_y = true;
                assert_eq!(r["points"].as_f64().unwrap_or(0.0), 5.0);
                assert_eq!(r["auto_unit"].as_str().unwrap(), "points");
                assert!((r["auto_value"].as_f64().unwrap_or(0.0) - 5.0).abs() < 1e-9);
            }
        }
        assert!(seen_x && seen_y);
    }
}

mod effort_comments_custom {
    use crate::common::cli::silent_in;
    use serde_json::Value;

    #[test]
    fn stats_effort_and_comments_and_custom_snapshot() {
        let temp = crate::common::temp_dir();

        // Create a few tasks with effort and custom fields
        silent_in(&temp).args(["task", "add", "A", "--effort", "2d", "--field", "team=eng"]).assert().success();
        silent_in(&temp).args(["task", "add", "B", "--effort", "5h", "--assign", "@bob", "--field", "team=eng"]).assert().success();
        silent_in(&temp).args(["task", "add", "C", "--effort", "1w", "--assign", "@alice", "--field", "priority_hint=low"]).assert().success();

        // Effort by assignee
        let out = crate::common::lotar_cmd()
            .unwrap()
            .current_dir(temp.path())
            .env("LOTAR_TEST_SILENT", "1")
            .args(["--format", "json", "stats", "effort", "--by", "assignee", "--global"])
            .output()
            .unwrap();
        assert!(out.status.success());
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["status"], "ok");
        assert_eq!(v["action"], "stats.effort");

        // Comments top (should be zero counts)
        let out = crate::common::lotar_cmd()
            .unwrap()
            .current_dir(temp.path())
            .env("LOTAR_TEST_SILENT", "1")
            .args(["--format", "json", "stats", "comments-top", "--global"])
            .output()
            .unwrap();
        assert!(out.status.success());
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["status"], "ok");
        assert_eq!(v["action"], "stats.comments.top");

        // Custom keys
        let out = crate::common::lotar_cmd()
            .unwrap()
            .current_dir(temp.path())
            .env("LOTAR_TEST_SILENT", "1")
            .args(["--format", "json", "stats", "custom-keys", "--global"])
            .output()
            .unwrap();
        assert!(out.status.success());
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["status"], "ok");
        assert_eq!(v["action"], "stats.custom.keys");

        // Custom field distribution
        let out = crate::common::lotar_cmd()
            .unwrap()
            .current_dir(temp.path())
            .env("LOTAR_TEST_SILENT", "1")
            .args(["--format", "json", "stats", "custom-field", "--field", "team", "--global"])
            .output()
            .unwrap();
        assert!(out.status.success());
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["status"], "ok");
        assert_eq!(v["action"], "stats.custom.field");
    }
}

#[test]
fn stats_comments_by_author_groups_by_comment_author() {
    let temp = crate::common::temp_dir();
    let project = temp.path().join(".tasks").join("TEST");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(
        project.join("1.yml"),
        "title: One\ncreated: '2026-01-01T00:00:00Z'\ncomments:\n  - date: '2026-01-02T00:00:00Z'\n    author: alice\n    text: a1\n  - date: '2026-01-03T00:00:00Z'\n    author: bob\n    text: b1\n  - date: '2026-01-04T00:00:00Z'\n    text: legacy\n",
    )
    .unwrap();
    std::fs::write(
        project.join("2.yml"),
        "title: Two\ncreated: '2026-01-01T00:00:00Z'\ncomments:\n  - date: '2026-01-05T00:00:00Z'\n    author: alice\n    text: a2\n",
    )
    .unwrap();

    let out = crate::common::lotar_cmd()
        .unwrap()
        .current_dir(temp.path())
        .env("LOTAR_TEST_SILENT", "1")
        .args(["--format", "json", "stats", "comments-by-author", "--global"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["action"], "stats.comments.by_author");
    assert_eq!(
        v["items"],
        serde_json::json!([
            {"author": "alice", "comments": 2},
            {"author": null, "comments": 1},
            {"author": "bob", "comments": 1},
        ])
    );

    silent_in(&temp)
        .args(["stats", "comments-by-author", "--global"])
        .assert()
        .success()
        .stdout(predicate::str::contains("   2  alice"))
        .stdout(predicate::str::contains("   1  bob"))
        .stdout(predicate::str::contains("   1  (no author)"));
}
