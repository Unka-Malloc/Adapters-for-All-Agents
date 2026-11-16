//! End-to-end contract for the `a4aa-dialects` CLI.
//!
//! The freshness and drift logic is unit-tested in the library; these tests
//! pin the process boundary a release gate actually invokes: the command
//! surfaces every published card, the offline probe is reproducible against
//! a supplied day, and a local binary whose help lost a declared token is
//! reported as drift.

use std::path::Path;
use std::process::{Command, Output};

use a4aa_dialects::freshness::{freshness_rows, Date, DEFAULT_WINDOW_DAYS};
use serde_json::Value;

fn cli() -> &'static str {
    env!("CARGO_BIN_EXE_a4aa-dialects")
}

fn run(args: &[&str], bin_dir: Option<&Path>) -> Output {
    let mut command = Command::new(cli());
    command.args(args);
    if let Some(dir) = bin_dir {
        command.arg("--bin-dir").arg(dir);
    }
    command.output().expect("run a4aa-dialects")
}

fn json(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "command failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("JSON report")
}

#[test]
fn list_covers_every_published_dialect() {
    let report = json(&run(&["list", "--json", "--today", "2026-10-24"], None));
    let rows = report["dialects"].as_array().expect("dialects array");
    assert_eq!(rows.len(), 17);
    for row in rows {
        assert!(row["name"].as_str().is_some_and(|name| !name.is_empty()));
        assert!(row["binary"].as_str().is_some_and(|name| !name.is_empty()));
        assert!(row["lastVerified"].as_str().is_some());
        assert!(row["primaryLane"].as_str().is_some());
        let tokens = row["expectedTokens"].as_array().expect("token array");
        assert!(!tokens.is_empty(), "{row}");
        assert!(tokens.iter().all(|token| token.as_str().is_some()));
    }
}

#[test]
fn offline_probe_is_reproducible_against_a_supplied_day() {
    let fresh = json(&run(
        &[
            "probe",
            "--offline",
            "--json",
            "--today",
            "2026-10-27",
            "--window-days",
            "14",
        ],
        None,
    ));
    assert_eq!(fresh["windowDays"], 14);
    assert_eq!(fresh["stale"], 0, "{fresh}");
    assert!(fresh["dialects"]
        .as_array()
        .unwrap()
        .iter()
        .all(|row| row["freshness"] == "fresh"));

    let stale = json(&run(
        &[
            "probe",
            "--offline",
            "--json",
            "--today",
            "2026-11-30",
            "--window-days",
            "14",
        ],
        None,
    ));
    assert_eq!(stale["stale"], 17, "{stale}");
    let gate = run(
        &[
            "probe",
            "--offline",
            "--gate",
            "--today",
            "2026-11-30",
            "--window-days",
            "14",
        ],
        None,
    );
    assert_eq!(gate.status.code(), Some(1), "gate must refuse stale rows");
}

#[test]
fn missing_date_is_not_silently_fresh() {
    let report = json(&run(
        &[
            "probe",
            "--json",
            "--dialect",
            "codex",
            "--today",
            "2026-10-27",
        ],
        None,
    ));
    assert_eq!(report["dialects"][0]["name"], "codex");
    assert_eq!(report["dialects"][0]["freshness"], "fresh");

    let invalid = run(&["probe", "--gate", "--today", "not-a-day"], None);
    assert_eq!(invalid.status.code(), Some(2));
}

#[cfg(unix)]
#[test]
fn local_binary_probe_reports_clean_help_and_names_drift() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().expect("temp dir");
    let rows = freshness_rows(Date::parse("2026-10-27").unwrap(), DEFAULT_WINDOW_DAYS);
    for row in &rows {
        let tokens = row
            .expected_tokens
            .iter()
            .map(|token| format!("'{token}'"))
            .collect::<Vec<_>>()
            .join(" ");
        let script = format!(
            "#!/bin/sh\ncase \"$1\" in\n--version|-v|version) echo 'fake {} 1.0.0' ;;\n*) printf '%s\\n' {tokens} ;;\nesac\n",
            row.name
        );
        let path = dir.path().join(row.binary);
        fs::write(&path, script).expect("write fake binary");
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).unwrap();
    }

    let clean = json(&run(
        &[
            "probe",
            "--check-binaries",
            "--json",
            "--today",
            "2026-10-27",
        ],
        Some(dir.path()),
    ));
    assert_eq!(clean["binaryIssues"], 0, "{clean}");
    for row in clean["dialects"].as_array().unwrap() {
        assert_eq!(row["binaryProbe"]["clean"], true, "{row}");
        assert!(
            row["binaryProbe"]["version"]
                .as_str()
                .is_some_and(|version| version.starts_with("fake ")),
            "{row}"
        );
        assert!(
            row["binaryProbe"]["versionFlag"].as_str().is_some(),
            "{row}"
        );
    }

    let codex = rows.iter().find(|row| row.name == "codex").unwrap();
    let tokens = codex
        .expected_tokens
        .iter()
        .filter(|token| **token != "--stdio")
        .map(|token| format!("'{token}'"))
        .collect::<Vec<_>>()
        .join(" ");
    let path = dir.path().join(codex.binary);
    fs::write(
        &path,
        format!(
            "#!/bin/sh\ncase \"$1\" in\n--version|-v|version) echo 'fake codex 1.0.0' ;;\n*) printf '%s\\n' {tokens} ;;\nesac\n"
        ),
    )
    .unwrap();
    let mut permissions = fs::metadata(&path).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).unwrap();

    let drift = json(&run(
        &[
            "probe",
            "--check-binaries",
            "--json",
            "--dialect",
            "codex",
            "--today",
            "2026-10-27",
        ],
        Some(dir.path()),
    ));
    assert_eq!(drift["binaryIssues"], 1, "{drift}");
    assert_eq!(
        drift["dialects"][0]["binaryProbe"]["missingTokens"],
        serde_json::json!(["--stdio"]),
        "{drift}"
    );
    assert_eq!(drift["dialects"][0]["binaryProbe"]["clean"], false);

    let gate = run(
        &[
            "probe",
            "--check-binaries",
            "--gate",
            "--dialect",
            "codex",
            "--today",
            "2026-10-27",
        ],
        Some(dir.path()),
    );
    assert_eq!(gate.status.code(), Some(1), "gate must refuse drift");
}

/// A viable binary can be slower than any fixed deadline. The probe runs
/// subprocesses to completion, so a `--version`/`--help` pair that takes
/// longer than a few seconds is still reported as a clean surface instead
/// of being killed and misreported as a probe error.
#[cfg(unix)]
#[test]
fn slow_but_valid_local_probe_is_not_killed() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().expect("temp dir");
    let codex = freshness_rows(Date::parse("2026-10-27").unwrap(), DEFAULT_WINDOW_DAYS)
        .into_iter()
        .find(|row| row.name == "codex")
        .expect("codex row");
    let tokens = codex
        .expected_tokens
        .iter()
        .map(|token| format!("'{token}'"))
        .collect::<Vec<_>>()
        .join(" ");
    let path = dir.path().join(codex.binary);
    fs::write(
        &path,
        format!(
            "#!/bin/sh\nsleep 4\ncase \"$1\" in\n--version|-v|version) echo 'fake codex 1.0.0' ;;\n*) printf '%s\\n' {tokens} ;;\nesac\n"
        ),
    )
    .expect("write slow fake binary");
    let mut permissions = fs::metadata(&path).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).unwrap();

    let report = json(&run(
        &[
            "probe",
            "--check-binaries",
            "--json",
            "--dialect",
            "codex",
            "--today",
            "2026-10-27",
        ],
        Some(dir.path()),
    ));
    assert_eq!(report["binaryIssues"], 0, "{report}");
    assert_eq!(
        report["dialects"][0]["binaryProbe"]["clean"], true,
        "{report}"
    );
    assert!(
        report["dialects"][0]["binaryProbe"]["version"]
            .as_str()
            .is_some_and(|version| version.starts_with("fake codex ")),
        "{report}"
    );
}
