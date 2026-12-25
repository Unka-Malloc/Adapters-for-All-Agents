//! The master native-capability table must describe every published card.
//!
//! This lives in the workspace package (the doc is not inside the
//! `a4aa-dialects` package), so the publishable dialect crate no longer
//! embeds a path that only exists in a checkout.

use a4aa::NativeStatus;

fn status_cell(status: NativeStatus) -> &'static str {
    match status {
        NativeStatus::Native => "native",
        NativeStatus::NotOffered => "not-offered",
        NativeStatus::Unadapted => "unadapted",
        NativeStatus::NonNative => "non-native",
    }
}

/// One table row's source line inside the doc section headed `section`,
/// selected by its `| name | date |` prefix.
fn doc_row<'a>(doc: &'a str, section: &str, prefix: &str) -> &'a str {
    let start = doc
        .find(section)
        .unwrap_or_else(|| panic!("docs/native-capability.md is missing {section:?}"));
    let body = &doc[start..];
    let end = body.find("\n## ").unwrap_or(body.len());
    body[..end]
        .lines()
        .find(|line| line.starts_with(prefix))
        .unwrap_or_else(|| panic!("row {prefix:?} missing in section {section:?}"))
}

/// The doc renders an absent config location as an em dash.
fn doc_cell(text: &str) -> &str {
    if text.is_empty() {
        "—"
    } else {
        text
    }
}

#[test]
fn master_doc_covers_every_native_table() {
    let doc = include_str!("../docs/native-capability.md");
    for (name, table) in a4aa_dialects::natives() {
        let needle = format!("| {name} | {} |", table.last_verified);
        assert!(
            doc.contains(&needle),
            "docs/native-capability.md must include {needle:?}"
        );
        let surfaces = format!(
            "| {name} | {} | {} | {} | {} | {} | {} |",
            table.last_verified,
            status_cell(table.surfaces.serve.status),
            status_cell(table.surfaces.sdk.status),
            status_cell(table.surfaces.acp.status),
            status_cell(table.surfaces.rpc.status),
            status_cell(table.surfaces.cli.status),
        );
        assert!(
            doc.contains(&surfaces),
            "interaction-surface row missing or stale: {surfaces}"
        );
        // The hook cells come from the owning adapter's raw surface now
        // (`config.hooks` is its `config_path`; `primitives.hooks` is its
        // native status)
        // — pin both the way the surface row is pinned so a moved source
        // cannot drift silently.
        let config_row = doc_row(
            doc,
            "## MCP registration and config locations",
            &format!("| {name} | {} |", table.last_verified),
        );
        let hooks_cell = config_row
            .split('|')
            .nth(6)
            .map(|cell| cell.trim().replace('`', ""))
            .unwrap_or_default();
        assert_eq!(
            hooks_cell,
            doc_cell(table.config.hooks),
            "config-location row's hooks cell drifted for {name}: {config_row}"
        );
        let primitives_row = doc_row(
            doc,
            "## AwP primitives",
            &format!("| {name} | {} |", table.last_verified),
        );
        let hooks_cell = primitives_row
            .split('|')
            .nth(12)
            .map(str::trim)
            .unwrap_or("");
        assert_eq!(
            hooks_cell,
            status_cell(table.primitives.hooks.status),
            "primitives row's hooks cell drifted for {name}: {primitives_row}"
        );
    }
    assert!(
        doc.contains("release gate"),
        "master table must describe the last_verified release gate"
    );
}
