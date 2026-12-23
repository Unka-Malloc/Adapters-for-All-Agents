use a4aa_factory::models::{
    collect_cached_provider_models, collect_home_model_catalog, collect_settings_models,
    list_models_request_line, parse_exec_help_models, parse_factory_model_ref,
    parse_list_models_response_line,
};
use std::fs;

#[test]
fn model_references_split_only_the_first_slash() {
    for (input, provider, id) in [
        (" custom:test/nested/m ", Some("test"), "nested/m"),
        ("test/m", Some("test"), "m"),
        ("bare", None, "bare"),
        // A `custom:<id>` selector without a provider slash stays verbatim:
        // `droid exec -m` and the ACP lane require the exact string.
        (
            "custom:opencode-go-deepseek-v4-1-flash-fast",
            None,
            "custom:opencode-go-deepseek-v4-1-flash-fast",
        ),
        ("custom:chatgpt/gpt-6-astra", Some("chatgpt"), "gpt-6-astra"),
        // A `custom:` id containing an uppercase `T` must not trip the
        // timestamp heuristic through the prefix's colon.
        ("custom:GPT-Turbo", None, "custom:GPT-Turbo"),
    ] {
        assert_eq!(
            parse_factory_model_ref(input),
            Some((provider.map(str::to_owned), id.into()))
        );
    }
    for bad in [
        "  ",
        "current-model",
        "Current-Model",
        "inherit",
        "Inherit",
        "default",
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

#[test]
fn list_models_response_preserves_connected_and_builtin_rows_side_by_side() {
    // Shapes verified live against `droid exec --input-format
    // stream-jsonrpc` (Factory 1.36.1): a connected ChatGPT route and its
    // built-in twin share a modelId family but never an `id`.
    let line = concat!(
        r#"{"jsonrpc":"2.0","type":"response","factoryProtocolVersion":"1.475.0","id":"7","result":{"models":["#,
        r#"{"id":"gpt-6.2-sol","modelId":"gpt-6.2-sol","modelProvider":"openai","displayName":"GPT-6.2 Sol","supportedReasoningEfforts":["low","medium","high","xhigh","max"],"isCustom":false,"disabled":false},"#,
        r#"{"id":"custom:chatgpt/gpt-6.2-sol","modelId":null,"modelProvider":"openai","displayName":"GPT-6.2 Sol · ChatGPT","supportedReasoningEfforts":["low","medium","high","xhigh","max"],"isCustom":true,"disabled":false},"#,
        r#"{"id":"gemini-4-carbon","modelId":"gemini-4-carbon","modelProvider":"google","displayName":"Gemini 4 Carbon","supportedReasoningEfforts":["low","medium","high"],"isCustom":false,"disabled":false},"#,
        r#"{"id":"auto","modelProvider":"factory","displayName":"Auto Model","supportedReasoningEfforts":["none"],"isCustom":false,"disabled":false}"#,
        r#"]}}"#
    );
    let rows = parse_list_models_response_line(line, "7").expect("a response for id 7");
    assert_eq!(rows.len(), 4);
    let builtin = rows.iter().find(|r| r.id == "gpt-6.2-sol").unwrap();
    let connected = rows
        .iter()
        .find(|r| r.id == "custom:chatgpt/gpt-6.2-sol")
        .unwrap();
    assert_eq!(builtin.display_name.as_deref(), Some("GPT-6.2 Sol"));
    assert_eq!(
        connected.display_name.as_deref(),
        Some("GPT-6.2 Sol · ChatGPT")
    );
    assert_eq!(connected.provider_id.as_deref(), Some("openai"));
    for (row, efforts) in [
        ("gpt-6.2-sol", vec!["low", "medium", "high", "xhigh", "max"]),
        (
            "custom:chatgpt/gpt-6.2-sol",
            vec!["low", "medium", "high", "xhigh", "max"],
        ),
        ("gemini-4-carbon", vec!["low", "medium", "high"]),
    ] {
        assert_eq!(
            rows.iter().find(|r| r.id == row).unwrap().reasoning_efforts,
            efforts
        );
    }
    assert!(rows
        .iter()
        .find(|r| r.id == "auto")
        .unwrap()
        .reasoning_efforts
        .is_empty());
    assert!(list_models_request_line("7").contains(r#""id":"7""#));
}

#[test]
fn exec_help_catalog_matches_details_by_display_name() {
    let help = "\
Available Models:
  gemini-4-carbon                               Gemini 4 Carbon
  gpt-6.2-sol                                   GPT-6.2 Sol (default)
  deepseek-v4-pro                               DeepSeek V4 Pro [Deprecated]

Custom Models:
  custom:opencode-go-deepseek-v4-1-flash-fast   OpenCode Go · DeepSeek V4.1 Flash Fast

Model details:
  - Gemini 4 Carbon: supports reasoning: Yes; supported: [low, medium, high]; default: medium
  - GPT-6.2 Sol: supports reasoning: Yes; supported: [low, medium, high, xhigh, max]; default: medium
  - DeepSeek V4 Pro [Deprecated]: supports reasoning: Yes; supported: [off, low, high, max]; default: high
  - OpenCode Go · DeepSeek V4.1 Flash Fast: supports reasoning: Yes; supported: [off, low, high, max]; default: max
";
    let catalog = parse_exec_help_models(help);
    assert_eq!(catalog.default_model.as_deref(), Some("gpt-6.2-sol"));
    assert_eq!(
        catalog
            .models
            .iter()
            .find(|r| r.id == "gpt-6.2-sol")
            .unwrap()
            .reasoning_efforts,
        ["low", "medium", "high", "xhigh", "max"]
    );
    assert_eq!(
        catalog
            .models
            .iter()
            .find(|r| r.id == "gemini-4-carbon")
            .unwrap()
            .reasoning_efforts,
        ["low", "medium", "high"]
    );
    assert_eq!(
        catalog
            .models
            .iter()
            .find(|r| r.id == "custom:opencode-go-deepseek-v4-1-flash-fast")
            .unwrap()
            .display_name
            .as_deref(),
        Some("OpenCode Go · DeepSeek V4.1 Flash Fast")
    );
}
