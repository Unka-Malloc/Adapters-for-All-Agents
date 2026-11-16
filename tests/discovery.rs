//! Discovery engine integration: the published cards project into a
//! [`ScanManifest`] — the card stays the single data authority, so a host
//! scanning carded agents needs no second catalog.

use a4aa::discovery::{DenySpec, HostRoots, ScanManifest};
use std::fs;
use std::path::{Path, PathBuf};

#[test]
fn from_cards_projects_the_card_surface_into_the_manifest() {
    let card = a4aa_codex::card();
    let manifest = ScanManifest::from_cards(&[card]);

    let roots = HostRoots::from_home(Path::new("/profile"));
    assert_eq!(
        manifest.config_path("codex", "macos", &roots),
        Some(PathBuf::from("/profile/.codex/config.toml"))
    );
    assert!(
        manifest
            .history_roots("codex", &roots)
            .iter()
            .any(|root| root.kind == "codex-session-store"
                && root.path == Path::new("/profile/.codex/sessions")),
        "codex card history root projects into the manifest"
    );
    assert_eq!(manifest.deny, DenySpec::standard());
}

#[test]
fn a_host_manifest_declares_custom_install_dirs_and_resolves_their_binary() {
    // A host manifest names its own non-standard install directories; the
    // absent deny spec falls back to the standard floor rather than widening
    // the scan.
    let manifest: ScanManifest = serde_json::from_str(
        r#"{
            "schema_version": "host.v1",
            "agents": [{
                "id": "vendor",
                "binary_names": ["vendor-agent"],
                "binaries": [
                    {"path": "{home}/.local/opt/vendor/bin"},
                    {"path": "{home}/.vendor/bin", "oses": ["macos"]}
                ]
            }]
        }"#,
    )
    .unwrap();
    assert_eq!(manifest.deny, DenySpec::standard());

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let home = std::env::temp_dir().join(format!(
        "a4aa-host-manifest-{}-{}",
        std::process::id(),
        stamp.subsec_nanos()
    ));
    let custom = home.join(".local").join("opt").join("vendor").join("bin");
    std::fs::create_dir_all(&custom).unwrap();
    let binary = custom.join("vendor-agent");
    std::fs::write(&binary, "synthetic").unwrap();

    let roots = HostRoots::from_home(&home);
    let dirs = manifest.binary_dirs("macos", &roots);
    assert!(dirs.contains(&custom));
    assert_eq!(
        manifest.find_binary_in_dirs(&["vendor-agent"], &dirs),
        Some(binary)
    );
    assert!(manifest.admitted_scan_path(&custom.join("vendor-agent"), "macos", &roots));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn native_yaml_toml_json_configs_follow_declared_roots_and_the_allowlist() {
    // The native configuration each agent keeps is declared by its card and
    // resolved through the host roots — discovery never hardcodes a config
    // path. One card per format keeps the three shapes in the same contract.
    let manifest =
        ScanManifest::from_cards(&[a4aa_codex::card(), a4aa_dsh::card(), a4aa_claude::card()]);

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let home = std::env::temp_dir().join(format!(
        "a4aa-native-config-{}-{}",
        std::process::id(),
        stamp.subsec_nanos()
    ));
    let configs = [
        ("codex", "TOML", home.join(".codex").join("config.toml")),
        ("dsh", "YAML", home.join(".dsh").join(".credentials.yaml")),
        ("claude", "JSON", home.join(".claude").join("settings.json")),
    ];
    for (_, _, path) in &configs {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "synthetic: true\n").unwrap();
    }
    let roots = HostRoots::from_home(&home);
    for (agent, format, path) in &configs {
        assert_eq!(
            manifest.config_path(agent, "macos", &roots).as_ref(),
            Some(path),
            "{format} config path for {agent} must follow the host home"
        );
        assert!(
            manifest.admitted_scan_path(path, "macos", &roots),
            "{format} config for {agent} must be on the declared allowlist"
        );
        assert!(
            manifest.probe_is_file(path, "macos", &roots),
            "{format} config for {agent} must be discoverable"
        );
    }

    // The roots are host-declared values, not hardcoded defaults: a custom
    // XDG config root moves a manifest-declared YAML config with it.
    let mut custom = HostRoots::from_home(&home);
    custom.xdg_config = Some(home.join("custom-config"));
    let declared: ScanManifest = serde_json::from_str(
        r#"{"agents":[{"id":"vendor","config":[{"path":"{xdg_config}/vendor/config.yaml"}]}]}"#,
    )
    .unwrap();
    let custom_config = custom
        .xdg_config
        .as_ref()
        .unwrap()
        .join("vendor")
        .join("config.yaml");
    assert_eq!(
        declared.config_path("vendor", "linux", &custom),
        Some(custom_config.clone())
    );
    fs::create_dir_all(custom_config.parent().unwrap()).unwrap();
    fs::write(&custom_config, "provider: synthetic\n").unwrap();
    assert!(declared.probe_is_file(&custom_config, "linux", &custom));

    // A declaration never overrides the deny floor: a config under a
    // personal home root is not admitted or probed.
    let denied: ScanManifest = serde_json::from_str(
        r#"{"agents":[{"id":"vendor","config":[{"path":"{home}/Documents/vendor/config.json"}]}]}"#,
    )
    .unwrap();
    let denied_config = home.join("Documents").join("vendor").join("config.json");
    fs::create_dir_all(denied_config.parent().unwrap()).unwrap();
    fs::write(&denied_config, "{}\n").unwrap();
    assert!(denied.denied(&denied_config, Some(&home)));
    assert!(!denied.admitted_scan_path(&denied_config, "macos", &roots));
    assert!(!denied.probe_is_file(&denied_config, "macos", &roots));

    // An existing config file no declaration names is not admitted just
    // because it has a native config extension.
    let undeclared = home.join(".vendor").join("config.yaml");
    fs::create_dir_all(undeclared.parent().unwrap()).unwrap();
    fs::write(&undeclared, "vendor: true\n").unwrap();
    assert!(!manifest.admitted_scan_path(&undeclared, "macos", &roots));
    assert!(!manifest.probe_is_file(&undeclared, "macos", &roots));

    let _ = fs::remove_dir_all(&home);
}

#[test]
fn every_published_card_declares_its_own_scan_surface() {
    for (_name, card) in a4aa_dialects::cards() {
        let manifest = ScanManifest::from_cards(&[card]);
        let roots = HostRoots::from_home(Path::new("/profile"));
        // A card's own locations admit on its own scan: every detection and
        // history root it declares expands and survives the deny spec.
        for root in manifest.history_roots(card.id, &roots) {
            assert!(
                manifest.admitted_scan_path(&root.path, "macos", &roots),
                "{:?} history root {} is not admit-scan-reachable",
                card.id,
                root.path.display(),
            );
        }
    }
}
