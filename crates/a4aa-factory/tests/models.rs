use a4aa_factory::models::{
    collect_cached_provider_models, collect_home_model_catalog, collect_settings_models,
    parse_factory_model_ref,
};
use std::fs;

#[test]
fn model_references_split_only_the_first_slash() {
    for (input, provider, id) in [
        (" custom:test/nested/m ", Some("test"), "nested/m"),
        ("test/m", Some("test"), "m"),
        ("bare", None, "bare"),
    ] {
        assert_eq!(
            parse_factory_model_ref(input),
            Some((provider.map(str::to_owned), id.into()))
        );
    }
    for bad in [
        "  ",
        "current-model",
        "custom:",
        "/empty",
        "test/",
        "custom:test/current-model",
        "$unresolved",
    ] {
        assert_eq!(parse_factory_model_ref(bad), None, "{bad}");
    }
}

#[test]
fn settings_collect_only_native_selectors_and_keep_distinct_providers() {
    let catalog = collect_settings_models(
        &r#"{
        "sessionDefaultSettings":{"model":" custom:first/shared "},
        "modelProviderChoices":{"selected":"second/shared","unmapped":true},
        "missionOrchestratorModel":"orchestrator",
        "missionModelSettings":{"workerModel":"worker","validationWorkerModel":"validation"},
        "subagentModelSettings":{"heavyModel":"heavy","mediumModel":"medium","lightModel":"light"},
        "nested":{"model":"not-selected"}, "compactionModel":"current-model"
    }"#
        .parse()
        .unwrap(),
    );
    assert_eq!(
        catalog.default_model.as_deref(),
        Some("custom:first/shared")
    );
    assert_eq!(catalog.models.len(), 10);
    for name in [
        "selected",
        "unmapped",
        "orchestrator",
        "worker",
        "validation",
        "heavy",
        "medium",
        "light",
    ] {
        assert!(catalog
            .models
            .iter()
            .any(|row| row.id == name && row.provider_id.is_none()));
    }
    for provider in ["first", "second"] {
        assert!(catalog
            .models
            .iter()
            .any(|row| row.id == "shared" && row.provider_id.as_deref() == Some(provider)));
    }
}

#[test]
fn cached_arrays_and_maps_emit_only_id_model_name_and_map_keys() {
    for (doc, expected) in [
        (
            r#"{"availableModels":{"key":{"id":"id","name":"name","model":"model","other":"ignored"},"id":{}}}"#,
            vec!["id", "key", "model", "name"],
        ),
        (
            r#"{"availableModels":[{"id":"id","model":"model","name":"name"},null,{"name":"id"},"other"]}"#,
            vec!["id", "model", "name"],
        ),
        (r#"{"availableModels":42,"id":"not-a-model"}"#, vec![]),
    ] {
        let rows = collect_cached_provider_models(&doc.parse().unwrap());
        assert_eq!(
            rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            expected
        );
    }
}

const CACHE: &str = ".factory/cache/connected-model-provider-models";
fn cached(id: &str) -> String {
    format!(r#"{{"availableModels":[{{"id":"{id}"}}]}}"#)
}

#[test]
fn scan_merges_nested_cache_files_and_ignores_out_of_scope_or_invalid_files() {
    let home = tempfile::tempdir().unwrap();
    assert_eq!(collect_home_model_catalog(home.path()), Default::default());
    let cache = home.path().join(CACHE);
    fs::create_dir_all(cache.join("p/sub")).unwrap();
    fs::write(
        home.path().join(".factory/settings.json"),
        r#"{"sessionDefaultSettings":{"model":"base"}}"#,
    )
    .unwrap();
    fs::write(cache.join("first.json"), cached("base")).unwrap();
    fs::write(cache.join("p/sub/second.json"), cached("nested")).unwrap();
    fs::write(cache.join("p/sub/no.txt"), cached("wrong-extension")).unwrap();
    fs::write(cache.join("bad.json"), "{").unwrap();
    fs::write(
        home.path().join(".factory/cache/other.json"),
        cached("other-cache"),
    )
    .unwrap();
    let deep = cache.join("a/b/c/d/e/f/g/h/i");
    fs::create_dir_all(&deep).unwrap();
    fs::write(deep.join("deep.json"), cached("too-deep")).unwrap();
    let mut oversized = cached("too-large");
    oversized.extend(std::iter::repeat_n(' ', 2 * 1024 * 1024));
    fs::write(cache.join("oversized.json"), oversized).unwrap();
    let catalog = collect_home_model_catalog(home.path());
    assert_eq!(catalog.default_model.as_deref(), Some("base"));
    assert_eq!(
        catalog
            .models
            .iter()
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>(),
        ["base", "nested"]
    );
}

#[cfg(unix)]
#[test]
fn scan_never_follows_linked_roots_directories_settings_or_cache_documents() {
    use std::os::unix::fs::symlink;
    let outside = tempfile::tempdir().unwrap();
    fs::write(
        outside.path().join("settings.json"),
        r#"{"sessionDefaultSettings":{"model":"outside"}}"#,
    )
    .unwrap();
    fs::write(outside.path().join("cache.json"), cached("outside")).unwrap();
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join(".factory");
    symlink(outside.path(), &root).unwrap();
    assert_eq!(collect_home_model_catalog(home.path()), Default::default());
    fs::remove_file(&root).unwrap();
    fs::create_dir(&root).unwrap();
    symlink(
        outside.path().join("settings.json"),
        root.join("settings.json"),
    )
    .unwrap();
    fs::create_dir_all(home.path().join(CACHE)).unwrap();
    let cache = home.path().join(CACHE);
    symlink(outside.path(), cache.join("linked")).unwrap();
    symlink(outside.path().join("cache.json"), cache.join("linked.json")).unwrap();
    symlink(&cache, cache.join("cycle")).unwrap();
    assert_eq!(collect_home_model_catalog(home.path()), Default::default());
}
