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

// ---------------------------------------------------------------------------
// Runtime source enumeration: ordered channels, wrapper dedup, versioned
// extension globs. Every fixture lives in a fresh temp home; nothing is
// executed.
// ---------------------------------------------------------------------------

/// A fresh temp home for one test's fixtures.
fn source_fixture_home(label: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let home = std::env::temp_dir().join(format!(
        "a4aa-sources-{label}-{}-{}",
        std::process::id(),
        stamp.subsec_nanos()
    ));
    fs::create_dir_all(&home).unwrap();
    home
}

/// A two-channel vendor agent: the desktop bundle runtime plus a
/// PATH-native standalone CLI.
fn two_channel_manifest() -> ScanManifest {
    serde_json::from_str(
        r#"{
            "agents": [{
                "id": "vendor",
                "binary_names": ["vendor"],
                "sources": [
                    {
                        "id": "desktop-app",
                        "kind": "desktop-app",
                        "label": "Desktop App",
                        "binaries": ["vendor"],
                        "binary_dirs": [
                            {"path": "{home}/Applications/Vendor.app/Contents/Resources/bin"}
                        ],
                        "apps": [
                            {"path": "{home}/Applications/Vendor.app/Contents/MacOS/Vendor"}
                        ]
                    },
                    {
                        "id": "cli",
                        "kind": "cli",
                        "label": "Vendor CLI",
                        "path_binaries": ["vendor"],
                        "binaries": ["vendor"]
                    }
                ]
            }]
        }"#,
    )
    .unwrap()
}

fn write_executable(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, "synthetic").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[test]
fn two_real_install_sources_enumerate_in_declared_priority_order() {
    let home = source_fixture_home("two-real");
    let manifest = two_channel_manifest();
    let bundled = home
        .join("Applications")
        .join("Vendor.app")
        .join("Contents")
        .join("Resources")
        .join("bin")
        .join("vendor");
    write_executable(&bundled);
    let standalone = home.join(".local").join("bin").join("vendor");
    write_executable(&standalone);

    let roots = HostRoots::from_home(&home);
    let sources = manifest.runtime_sources(
        "vendor",
        "macos",
        &roots,
        &[home.join(".local").join("bin")],
    );
    assert_eq!(
        sources.len(),
        2,
        "same name, different installs: two sources"
    );
    assert_eq!(sources[0].source_id, "desktop-app");
    assert_eq!(sources[0].executables, vec![bundled]);
    assert_eq!(sources[1].source_id, "cli");
    assert_eq!(sources[1].executables, vec![standalone]);
    assert!(sources.iter().all(|source| source.available()));
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn a_path_wrapper_delegating_into_the_bundle_joins_that_source() {
    let home = source_fixture_home("exec-wrapper with space");
    let manifest = two_channel_manifest();
    let bundled = home
        .join("Applications")
        .join("Vendor.app")
        .join("Contents")
        .join("Resources")
        .join("bin")
        .join("vendor");
    write_executable(&bundled);

    // The wrapper is the only `vendor` on PATH and execs the bundled
    // runtime: one install, one source, the wrapper an alternate launch
    // path — never a second, equivalent source.
    let wrapper = home.join(".local").join("bin").join("vendor");
    write_executable(&wrapper);
    fs::write(
        &wrapper,
        format!("#!/bin/sh\nexec \"{}\" \"$@\"\n", bundled.display()),
    )
    .unwrap();

    let roots = HostRoots::from_home(&home);
    let sources = manifest.runtime_sources(
        "vendor",
        "macos",
        &roots,
        &[home.join(".local").join("bin")],
    );
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].source_id, "desktop-app");
    assert_eq!(sources[0].executables, vec![bundled.clone(), wrapper]);
    let _ = fs::remove_dir_all(&home);
}

#[cfg(unix)]
#[test]
fn a_path_symlink_into_the_bundle_joins_that_source() {
    let home = source_fixture_home("symlink");
    let manifest = two_channel_manifest();
    let bundled = home
        .join("Applications")
        .join("Vendor.app")
        .join("Contents")
        .join("Resources")
        .join("bin")
        .join("vendor");
    write_executable(&bundled);

    let link = home.join(".local").join("bin").join("vendor");
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    // A relative target keeps the fixture inside the walk's one-symlink
    // budget the way real user installs (`~/.local/bin` → `~/Applications`)
    // are shaped; an absolute temp-dir target would re-traverse the
    // macOS `/var` firmlink and trip the engine's loop guard.
    std::os::unix::fs::symlink(
        "../../Applications/Vendor.app/Contents/Resources/bin/vendor",
        &link,
    )
    .unwrap();

    let roots = HostRoots::from_home(&home);
    let sources = manifest.runtime_sources(
        "vendor",
        "macos",
        &roots,
        &[home.join(".local").join("bin")],
    );
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].source_id, "desktop-app");
    assert_eq!(sources[0].executables, vec![bundled, link]);
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn a_wrapper_delegating_outside_every_bundle_stays_its_own_source() {
    let home = source_fixture_home("npm-wrapper");
    let manifest = two_channel_manifest();
    let bundled = home
        .join("Applications")
        .join("Vendor.app")
        .join("Contents")
        .join("Resources")
        .join("bin")
        .join("vendor");
    write_executable(&bundled);

    // An npm-style global install: the shim execs the node_modules entry,
    // outside every declared bundle — a distinct, healthy source.
    let entry = home
        .join(".local")
        .join("lib")
        .join("vendor")
        .join("bin.js");
    write_executable(&entry);
    let wrapper = home.join(".local").join("bin").join("vendor");
    write_executable(&wrapper);
    fs::write(
        &wrapper,
        "#!/bin/sh\nexec \"$HOME/.local/lib/vendor/bin.js\" \"$@\"\n",
    )
    .unwrap();

    let roots = HostRoots::from_home(&home);
    let sources = manifest.runtime_sources(
        "vendor",
        "macos",
        &roots,
        &[home.join(".local").join("bin")],
    );
    assert_eq!(sources.len(), 2);
    assert_eq!(sources[0].source_id, "desktop-app");
    assert_eq!(sources[1].source_id, "cli");
    assert_eq!(sources[1].executables, vec![wrapper]);
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn a_broken_delegation_is_never_offered_as_a_source() {
    let home = source_fixture_home("broken-wrapper");
    let manifest = two_channel_manifest();
    let bundled = home
        .join("Applications")
        .join("Vendor.app")
        .join("Contents")
        .join("Resources")
        .join("bin")
        .join("vendor");
    write_executable(&bundled);

    // The wrapper's exec target is gone: not a healthy source, and not a
    // reason to fabricate one.
    let wrapper = home.join(".local").join("bin").join("vendor");
    write_executable(&wrapper);
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nexec {} \"$@\"\n",
            home.join("Applications")
                .join("Vendor.app")
                .join("Contents")
                .join("Resources")
                .join("bin")
                .join("gone")
                .display()
        ),
    )
    .unwrap();

    let roots = HostRoots::from_home(&home);
    let sources = manifest.runtime_sources(
        "vendor",
        "macos",
        &roots,
        &[home.join(".local").join("bin")],
    );
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].source_id, "desktop-app");
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn versioned_extension_dirs_enumerate_as_one_channel_and_admit_their_children() {
    let home = source_fixture_home("extension-glob");
    let manifest: ScanManifest = serde_json::from_str(
        r#"{
            "agents": [{
                "id": "kilo",
                "binary_names": ["kilo"],
                "sources": [
                    {
                        "id": "extension",
                        "kind": "extension",
                        "label": "VS Code Extension",
                        "binaries": ["kilo"],
                        "binary_dirs": [
                            {"path": "{home}/.vscode/extensions/kilocode.kilo-code-*/bin"}
                        ]
                    },
                    {
                        "id": "cli",
                        "kind": "cli",
                        "label": "Kilo CLI",
                        "path_binaries": ["kilo"]
                    }
                ]
            }]
        }"#,
    )
    .unwrap();

    let extensions = home.join(".vscode").join("extensions");
    let mut versioned = Vec::new();
    for version in ["7.4.2", "7.10.0"] {
        let dir = extensions.join(format!("kilocode.kilo-code-{version}-darwin-arm64"));
        write_executable(&dir.join("bin").join("kilo"));
        versioned.push(dir.join("bin").join("kilo"));
    }
    let standalone = home.join(".local").join("bin").join("kilo");
    write_executable(&standalone);

    let roots = HostRoots::from_home(&home);
    // The glob's parent stays the admitted scan prefix: every matching
    // versioned child is a location discovery may state.
    assert!(manifest.admitted_scan_path(&versioned[0], "macos", &roots));

    let sources =
        manifest.runtime_sources("kilo", "macos", &roots, &[home.join(".local").join("bin")]);
    assert_eq!(sources.len(), 2);
    assert_eq!(sources[0].source_id, "extension");
    // Every matching versioned install is a candidate of the one channel;
    // ranking them is the host's policy, not discovery's.
    assert_eq!(sources[0].executables.len(), 2);
    assert!(sources[0].executables.contains(&versioned[0]));
    assert!(sources[0].executables.contains(&versioned[1]));
    assert_eq!(sources[1].source_id, "cli");
    assert_eq!(sources[1].executables, vec![standalone]);
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn a_web_channel_enumerates_without_a_local_probe_and_empty_channels_drop() {
    let manifest: ScanManifest = serde_json::from_str(
        r#"{
            "agents": [{
                "id": "hosted",
                "sources": [
                    {"id": "cli", "kind": "cli", "label": "Hosted CLI", "path_binaries": ["hosted"]},
                    {"id": "web", "kind": "web", "label": "Web"}
                ]
            }]
        }"#,
    )
    .unwrap();
    let roots = HostRoots::from_home(Path::new("/nonexistent-home"));
    let sources = manifest.runtime_sources("hosted", "macos", &roots, &[]);
    // The cli channel found nothing and drops; the web channel is a
    // declared selection target with no local launchable.
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].source_id, "web");
    assert_eq!(sources[0].kind, "web");
    assert!(!sources[0].available());
}

#[test]
fn published_cards_project_their_channels_into_the_manifest_document() {
    let manifest = ScanManifest::from_cards(&[a4aa_codex::card(), a4aa_factory::card()]);
    let codex = manifest
        .agents
        .iter()
        .find(|agent| agent.id == "codex")
        .unwrap();
    assert_eq!(
        codex
            .sources
            .iter()
            .map(|source| source.id.as_str())
            .collect::<Vec<_>>(),
        vec!["desktop-app", "cli"]
    );
    assert_eq!(
        codex
            .sources
            .iter()
            .map(|source| source.kind.as_str())
            .collect::<Vec<_>>(),
        vec!["desktop-app", "cli"]
    );
    assert_eq!(codex.sources[0].label, "Desktop App");
    let factory = manifest
        .agents
        .iter()
        .find(|agent| agent.id == "factory")
        .unwrap();
    assert_eq!(
        factory
            .sources
            .iter()
            .map(|source| source.label.as_str())
            .collect::<Vec<_>>(),
        vec!["Desktop App", "Droid CLI"]
    );
    // Cards without declared channels keep the flat detection surface and
    // project no sources.
    let manifest = ScanManifest::from_cards(&[a4aa_pi::card()]);
    assert!(manifest.agents[0].sources.is_empty());
}
