//! Model references from Factory settings, its connected-provider cache, and
//! the native `droid` catalog surfaces: the live `droid.list_models` protocol
//! response and the offline `droid exec --help` text.

use a4aa::catalog::{files::CatalogDirectory, model_name, CatalogModelRow, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FactorySettingsCatalog {
    /// Preserve the configured spelling, including `custom:` when present.
    pub default_model: Option<String>,
    pub models: Vec<CatalogModelRow>,
}

/// Offline catalog parsed from `droid exec --help` (`Available Models`,
/// `Custom Models`, and `Model details`). The help text carries no provider
/// information, so every row is provider-less.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FactoryHelpCatalog {
    pub default_model: Option<String>,
    pub models: Vec<CatalogModelRow>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FactoryHomeCatalog {
    pub default_model: Option<String>,
    /// Deduplicated union of settings and cache rows, keyed by provider and id.
    pub models: Vec<CatalogModelRow>,
}

/// Settings values that name a policy, not a selectable model. Compared
/// case-insensitively: `subagentModelSettings` writes `"inherit"`.
fn is_model_sentinel(raw: &str) -> bool {
    matches!(
        raw.to_ascii_lowercase().as_str(),
        "current-model" | "inherit" | "default"
    )
}

pub fn parse_factory_model_ref(raw: &str) -> Option<(Option<String>, String)> {
    let raw = raw.trim();
    if is_model_sentinel(raw) {
        return None;
    }
    let (custom, reference) = match raw.strip_prefix("custom:") {
        Some(rest) => (true, rest),
        None => (false, raw),
    };
    if reference.is_empty() {
        return None;
    }
    let (provider, id) = match reference.split_once('/') {
        Some((provider, model)) => (Some(model_name(provider)?.to_owned()), model_name(model)?),
        // `custom:<id>` without a provider slash is the native selector that
        // `droid exec -m` and the ACP lane require verbatim: the id keeps the
        // whole reference, including the `custom:` prefix.
        None if custom => return model_name(reference).map(|_| (None, raw.to_owned())),
        None => (None, model_name(reference)?),
    };
    (id != "current-model" && model_name(reference).is_some()).then(|| (provider, id.to_owned()))
}

type Rows = BTreeMap<(Option<String>, String), CatalogModelRow>;
fn add(rows: &mut Rows, raw: &str) -> bool {
    if let Some((provider_id, id)) = parse_factory_model_ref(raw) {
        rows.entry((
            provider_id.as_ref().map(|s| s.to_ascii_lowercase()),
            id.to_ascii_lowercase(),
        ))
        .or_insert_with(|| CatalogModelRow {
            id,
            provider_id,
            display_name: None,
            reasoning_efforts: Vec::new(),
        });
        return true;
    }
    false
}

/// Rows for the user's `customModels` entries. `id` is the native selector
/// (`custom:...` stays verbatim); `displayName`, `provider`, and the single
/// `reasoningEffort` enrich a row the id alone would carry without them.
fn collect_custom_models(doc: &Value, rows: &mut Rows) {
    let Some(entries) = doc.get("customModels").and_then(Value::as_array) else {
        return;
    };
    for entry in entries {
        let Some(id) = entry.get("id").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        let Some((parsed_provider, id)) = parse_factory_model_ref(id) else {
            continue;
        };
        let provider = parsed_provider.or_else(|| {
            entry
                .get("provider")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        });
        let display_name = optional_field(entry.get("displayName"));
        let reasoning_efforts = entry
            .get("reasoningEffort")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty() && !value.eq_ignore_ascii_case("none"))
            .map(|value| vec![value.to_owned()])
            .unwrap_or_default();
        let row = rows
            .entry((
                provider.as_ref().map(|s| s.to_ascii_lowercase()),
                id.to_ascii_lowercase(),
            ))
            .or_insert_with(|| CatalogModelRow {
                id: id.clone(),
                provider_id: provider.clone(),
                display_name: None,
                reasoning_efforts: Vec::new(),
            });
        if row.display_name.is_none() {
            row.display_name = display_name;
        }
        if row.reasoning_efforts.is_empty() {
            row.reasoning_efforts = reasoning_efforts;
        }
    }
}

fn optional_field(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|trimmed| !trimmed.is_empty())
        .map(str::to_owned)
}

fn settings(doc: &Value, rows: &mut Rows) -> Option<String> {
    let default = doc
        .pointer("/sessionDefaultSettings/model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| add(rows, s));
    if let Some(choices) = doc.get("modelProviderChoices").and_then(Value::as_object) {
        for (id, value) in choices {
            add(rows, id);
            if let Some(value) = value.as_str() {
                add(rows, value);
            }
        }
    }
    collect_custom_models(doc, rows);
    for path in [
        "/missionOrchestratorModel",
        "/missionModelSettings/workerModel",
        "/missionModelSettings/validationWorkerModel",
        "/subagentModelSettings/heavyModel",
        "/subagentModelSettings/mediumModel",
        "/subagentModelSettings/lightModel",
    ] {
        if let Some(value) = doc.pointer(path).and_then(Value::as_str) {
            add(rows, value);
        }
    }
    default.map(str::to_owned)
}

pub fn collect_settings_models(doc: &Value) -> FactorySettingsCatalog {
    let mut rows = Rows::new();
    FactorySettingsCatalog {
        default_model: settings(doc, &mut rows),
        models: rows.into_values().collect(),
    }
}

fn cached(doc: &Value, rows: &mut Rows) {
    fn add_fields(row: &Value, rows: &mut Rows) {
        for key in ["id", "model", "name"] {
            if let Some(value) = row.get(key).and_then(Value::as_str) {
                add(rows, value);
            }
        }
    }
    match doc.get("availableModels") {
        Some(Value::Object(map)) => {
            for (key, value) in map {
                add(rows, key);
                add_fields(value, rows);
            }
        }
        Some(Value::Array(array)) => {
            for value in array {
                add_fields(value, rows);
            }
        }
        _ => {}
    }
}

pub fn collect_cached_provider_models(doc: &Value) -> Vec<CatalogModelRow> {
    let mut rows = Rows::new();
    cached(doc, &mut rows);
    rows.into_values().collect()
}

pub fn collect_home_model_catalog(home: &Path) -> FactoryHomeCatalog {
    let Some(dir) = CatalogDirectory::open(home).and_then(|home| home.child(".factory")) else {
        return FactoryHomeCatalog::default();
    };
    let mut rows = Rows::new();
    let default_model = dir
        .read_json("settings.json")
        .and_then(|doc| settings(&doc, &mut rows));
    if let Some(cache) = dir
        .child("cache")
        .and_then(|dir| dir.child("connected-model-provider-models"))
    {
        cache.visit_json(|doc| cached(&doc, &mut rows));
    }
    FactoryHomeCatalog {
        default_model,
        models: rows.into_values().collect(),
    }
}

/// Spawn arguments for the native `stream-jsonrpc` session protocol, which
/// answers `droid.list_models` without opening or persisting a session.
pub const LIST_MODELS_SPAWN_ARGS: &[&str] = &[
    "exec",
    "--input-format",
    "stream-jsonrpc",
    "--output-format",
    "stream-jsonrpc",
];

/// The one request line that makes the native protocol answer with the live
/// model catalog (`{"type":"response","id":...,"result":{"models":[...]}}`).
pub fn list_models_request_line(request_id: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","factoryApiVersion":"1.0.0","factoryProtocolVersion":"1.269.0","type":"request","id":"{}","method":"droid.list_models","params":{{}}}}"#,
        json_string_content(request_id)
    )
}

/// Escape `raw` as the inside of a JSON string literal.
fn json_string_content(raw: &str) -> String {
    let mut escaped = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            control if (control as u32) < 0x20 => {
                escaped.push_str(&format!("\\u{:04x}", control as u32))
            }
            other => escaped.push(other),
        }
    }
    escaped
}

/// Parse one `stream-jsonrpc` line into catalog rows. `None` means "not the
/// response to `expected_id`" or "the protocol reported an error", so a
/// caller keeps reading lines or falls back to an offline catalog.
pub fn parse_list_models_response_line(
    line: &str,
    expected_id: &str,
) -> Option<Vec<CatalogModelRow>> {
    let doc: Value = line.trim().parse().ok()?;
    if doc.get("type").and_then(Value::as_str) != Some("response") {
        return None;
    }
    if doc.get("id").and_then(Value::as_str) != Some(expected_id) {
        return None;
    }
    if doc.get("error").is_some() {
        return None;
    }
    Some(collect_rpc_list_models(&doc))
}

/// Rows from a `droid.list_models` payload. The whole response document, the
/// bare result object, and the `availableModels` spelling are all accepted.
/// Rows keep the native array order, deduplicated.
pub fn collect_rpc_list_models(doc: &Value) -> Vec<CatalogModelRow> {
    let Some(models) = doc
        .pointer("/result/models")
        .or_else(|| doc.get("models"))
        .or_else(|| doc.get("availableModels"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut rows = Vec::with_capacity(models.len());
    let mut seen = BTreeSet::new();
    for model in models {
        let Some(row) = rpc_model_row(model) else {
            continue;
        };
        let key = (
            row.provider_id.as_ref().map(|p| p.to_ascii_lowercase()),
            row.id.to_ascii_lowercase(),
        );
        if seen.insert(key) {
            rows.push(row);
        }
    }
    rows
}

fn rpc_model_row(model: &Value) -> Option<CatalogModelRow> {
    if model.get("disabled").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let id = model
        .get("id")
        .or_else(|| model.get("modelId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty() && !is_model_sentinel(id))?;
    Some(CatalogModelRow {
        id: id.to_owned(),
        provider_id: optional_field(model.get("modelProvider")),
        display_name: optional_field(model.get("displayName"))
            .or_else(|| optional_field(model.get("shortDisplayName"))),
        reasoning_efforts: reasoning_efforts_from_supported(model.get("supportedReasoningEfforts")),
    })
}

/// Effort tiers in native order. A lone `none` means the model exposes no
/// configurable effort at all (`Auto Model`), not a selectable tier; kept
/// as a real tier when it appears alongside other levels (`GPT-6 Sol`).
fn reasoning_efforts_from_supported(value: Option<&Value>) -> Vec<String> {
    let Some(levels) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let efforts: Vec<String> = levels
        .iter()
        .filter_map(Value::as_str)
        .map(|level| level.trim().to_owned())
        .filter(|level| !level.is_empty())
        .collect();
    match efforts.as_slice() {
        [only] if only.eq_ignore_ascii_case("none") => Vec::new(),
        _ => efforts,
    }
}

/// Offline catalog parsed from `droid exec --help`: `Available Models` and
/// `Custom Models` rows, with per-model reasoning lists matched back from
/// `Model details` by display name. A ` (default)` marker on a display name
/// selects `default_model` and is stripped from the name itself.
pub fn parse_exec_help_models(raw: &str) -> FactoryHelpCatalog {
    let mut rows = Rows::new();
    let mut default_model = None;
    let mut details: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut section = HelpSection::Other;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !line.starts_with([' ', '\t']) {
            section = match trimmed {
                "Available Models:" | "Custom Models:" => HelpSection::Models,
                "Model details:" => HelpSection::Details,
                _ => HelpSection::Other,
            };
            continue;
        }
        match section {
            HelpSection::Models => {
                if let Some((id, display, default)) = parse_help_model_line(trimmed) {
                    if parse_factory_model_ref(id).is_some() {
                        let row =
                            rows.entry((None, id.to_ascii_lowercase()))
                                .or_insert_with(|| CatalogModelRow {
                                    id: id.to_owned(),
                                    provider_id: None,
                                    display_name: Some(display.to_owned()),
                                    reasoning_efforts: Vec::new(),
                                });
                        if row.display_name.is_none() {
                            row.display_name = Some(display.to_owned());
                        }
                        if default {
                            default_model = Some(id.to_owned());
                        }
                    }
                }
            }
            HelpSection::Details => {
                if let Some((display, efforts)) = parse_help_details_line(trimmed) {
                    details.insert(display, efforts);
                }
            }
            HelpSection::Other => {}
        }
    }
    let mut models: Vec<CatalogModelRow> = rows.into_values().collect();
    for row in &mut models {
        if let Some(efforts) = row
            .display_name
            .as_deref()
            .and_then(|name| details.get(name))
        {
            row.reasoning_efforts = efforts.clone();
        }
    }
    FactoryHelpCatalog {
        default_model,
        models,
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum HelpSection {
    Models,
    Details,
    Other,
}

/// `  <id>   <Display Name> (default)` — ids never contain spaces, and the
/// display name follows the first run of two or more spaces.
fn parse_help_model_line(trimmed: &str) -> Option<(&str, &str, bool)> {
    let (id, display) = trimmed.split_once("  ")?;
    let id = id.trim();
    let display = display.trim();
    if id.is_empty() || display.is_empty() {
        return None;
    }
    let (display, default) = match display.strip_suffix(" (default)") {
        Some(display) => (display.trim_end(), true),
        None => (display, false),
    };
    Some((id, display, default))
}

/// `- <Display Name>: supports reasoning: Yes|No; supported: [a, b]; default: <d>`
fn parse_help_details_line(trimmed: &str) -> Option<(String, Vec<String>)> {
    let rest = trimmed.strip_prefix("- ")?.trim_start();
    let (display, tail) = rest.split_once(": supports reasoning: ")?;
    let (supports, levels) = tail.split_once("; supported: ")?;
    let levels = levels.split("; ").next()?.trim();
    let inner = levels.strip_prefix('[')?.strip_suffix(']')?;
    let mut efforts: Vec<String> = Vec::new();
    if supports.trim().eq_ignore_ascii_case("yes") {
        efforts.extend(
            inner
                .split(',')
                .map(|level| level.trim().to_owned())
                .filter(|level| !level.is_empty()),
        );
    }
    if efforts.len() == 1 && efforts[0].eq_ignore_ascii_case("none") {
        efforts.clear();
    }
    Some((display.trim().to_owned(), efforts))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(text: &str) -> Value {
        text.parse().expect("test json")
    }

    fn row<'a>(models: &'a [CatalogModelRow], id: &str) -> &'a CatalogModelRow {
        models
            .iter()
            .find(|candidate| candidate.id == id)
            .unwrap_or_else(|| panic!("row {id} missing"))
    }

    #[test]
    fn settings_filters_sentinels_and_keeps_custom_selectors_verbatim() {
        let doc = json(
            r#"{
            "sessionDefaultSettings": {"model": "custom:opencode-go-deepseek-v4-1-flash-fast"},
            "subagentModelSettings": {
                "heavyModel": "inherit",
                "mediumModel": "Inherit",
                "lightModel": "Default"
            },
            "missionOrchestratorModel": "gemini-4-carbon",
            "modelProviderChoices": {"chatgpt": "custom:chatgpt/gpt-6-astra"}
        }"#,
        );
        let catalog = collect_settings_models(&doc);
        let ids: Vec<&str> = catalog.models.iter().map(|row| row.id.as_str()).collect();
        assert!(!ids.iter().any(|id| id.eq_ignore_ascii_case("inherit")));
        assert!(!ids.iter().any(|id| id.eq_ignore_ascii_case("default")));
        assert_eq!(
            catalog.default_model.as_deref(),
            Some("custom:opencode-go-deepseek-v4-1-flash-fast")
        );
        assert_eq!(
            row(
                &catalog.models,
                "custom:opencode-go-deepseek-v4-1-flash-fast"
            )
            .provider_id,
            None
        );
        assert_eq!(
            row(&catalog.models, "gpt-6-astra").provider_id.as_deref(),
            Some("chatgpt")
        );
        assert!(row(&catalog.models, "gemini-4-carbon")
            .reasoning_efforts
            .is_empty());
    }

    #[test]
    fn settings_enriches_rows_from_custom_models() {
        let doc = json(
            r#"{
            "customModels": [
                {
                    "id": "custom:opencode-go-deepseek-v4-1-flash-fast",
                    "displayName": "OpenCode Go · DeepSeek V4.1 Flash Fast",
                    "provider": "generic-chat-completion-api",
                    "reasoningEffort": "max"
                },
                {
                    "id": "opencode-go-deepseek",
                    "displayName": "OpenCode Go · DeepSeek",
                    "provider": "generic-chat-completion-api",
                    "reasoningEffort": "none"
                }
            ]
        }"#,
        );
        let catalog = collect_settings_models(&doc);
        let fast = row(
            &catalog.models,
            "custom:opencode-go-deepseek-v4-1-flash-fast",
        );
        assert_eq!(
            fast.display_name.as_deref(),
            Some("OpenCode Go · DeepSeek V4.1 Flash Fast")
        );
        assert_eq!(
            fast.provider_id.as_deref(),
            Some("generic-chat-completion-api")
        );
        assert_eq!(fast.reasoning_efforts, vec!["max"]);
        let plain = row(&catalog.models, "opencode-go-deepseek");
        assert_eq!(
            plain.display_name.as_deref(),
            Some("OpenCode Go · DeepSeek")
        );
        assert_eq!(plain.reasoning_efforts, Vec::<String>::new());
    }

    #[test]
    fn list_models_request_line_carries_the_verified_envelope() {
        assert_eq!(
            list_models_request_line("1"),
            r#"{"jsonrpc":"2.0","factoryApiVersion":"1.0.0","factoryProtocolVersion":"1.269.0","type":"request","id":"1","method":"droid.list_models","params":{}}"#
        );
        assert_eq!(
            list_models_request_line("q\"7"),
            r#"{"jsonrpc":"2.0","factoryApiVersion":"1.0.0","factoryProtocolVersion":"1.269.0","type":"request","id":"q\"7","method":"droid.list_models","params":{}}"#
        );
    }

    #[test]
    fn list_models_rows_carry_native_efforts_and_skip_disabled() {
        let line = concat!(
            r#"{"jsonrpc":"2.0","type":"response","factoryProtocolVersion":"1.275.0","id":"1","result":{"models":["#,
            r#"{"id":"auto","modelProvider":"factory","displayName":"Auto Model","supportedReasoningEfforts":["none"]},"#,
            r#"{"id":"claude-fable-5.1","modelProvider":"anthropic","displayName":"Fable 5.1","supportedReasoningEfforts":["off","low","medium","high","xhigh","max"]},"#,
            r#"{"id":"gemini-4-argon","modelProvider":"google","displayName":"Gemini 4 Argon","supportedReasoningEfforts":["low","medium","high"]},"#,
            r#"{"id":"gpt-6-sol","modelProvider":"openai","displayName":"GPT-6 Sol","supportedReasoningEfforts":["none","low","medium","high","xhigh","max"]},"#,
            r#"{"id":"custom:opencode-go-deepseek-v4-1-flash-fast","modelProvider":"generic-chat-completion-api","displayName":"OpenCode Go · DeepSeek V4.1 Flash Fast","supportedReasoningEfforts":["off","low","high","max"]},"#,
            r#"{"id":"disabled-one","modelId":"disabled-one","displayName":"Disabled One","disabled":true},"#,
            r#"{"modelId":"model-id-only","modelProvider":"openai","shortDisplayName":"Id Only"},"#,
            r#"{"id":"inherit"},{"id":""}"#,
            r#"]}}"#
        );
        let rows = parse_list_models_response_line(line, "1").expect("a response for id 1");
        assert_eq!(row(&rows, "auto").reasoning_efforts, Vec::<String>::new());
        assert_eq!(
            row(&rows, "claude-fable-5.1").reasoning_efforts,
            vec!["off", "low", "medium", "high", "xhigh", "max"]
        );
        assert_eq!(
            row(&rows, "gemini-4-argon").reasoning_efforts,
            vec!["low", "medium", "high"]
        );
        assert_eq!(
            row(&rows, "gpt-6-sol").reasoning_efforts,
            vec!["none", "low", "medium", "high", "xhigh", "max"]
        );
        assert_eq!(
            row(&rows, "custom:opencode-go-deepseek-v4-1-flash-fast").id,
            "custom:opencode-go-deepseek-v4-1-flash-fast"
        );
        assert_eq!(
            row(&rows, "custom:opencode-go-deepseek-v4-1-flash-fast")
                .display_name
                .as_deref(),
            Some("OpenCode Go · DeepSeek V4.1 Flash Fast")
        );
        assert!(!rows.iter().any(|candidate| candidate.id == "disabled-one"));
        let id_only = row(&rows, "model-id-only");
        assert_eq!(id_only.display_name.as_deref(), Some("Id Only"));
        assert!(id_only.reasoning_efforts.is_empty());
        assert!(!rows.iter().any(|candidate| candidate.id == "inherit"));
    }

    #[test]
    fn list_models_response_line_gates_type_id_and_errors() {
        let models = r#""result":{"models":[{"id":"m1"}]}"#;
        assert!(parse_list_models_response_line(
            &format!(r#"{{"type":"response","id":"2",{models}}}"#),
            "1"
        )
        .is_none());
        assert!(parse_list_models_response_line(
            r#"{"type":"response","id":"1","error":{"code":-32602,"message":"Invalid model"}}"#,
            "1"
        )
        .is_none());
        assert!(parse_list_models_response_line(
            &format!(r#"{{"type":"notification","id":"1",{models}}}"#),
            "1"
        )
        .is_none());
        assert!(parse_list_models_response_line("not json", "1").is_none());
        let rows = parse_list_models_response_line(
            &format!(r#"{{"type":"response","id":"1",{models}}}"#),
            "1",
        )
        .expect("matching response");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "m1");
    }

    #[test]
    fn list_models_accepts_bare_result_and_available_models_shapes() {
        let bare = json(r#"{"models":[{"id":"m1","supportedReasoningEfforts":["high"]}]}"#);
        let rows = collect_rpc_list_models(&bare);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "m1");
        assert_eq!(rows[0].reasoning_efforts, vec!["high"]);
        let available = json(r#"{"availableModels":[{"id":"m2"},{"id":"m2"}]}"#);
        let rows = collect_rpc_list_models(&available);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "m2");
        assert!(collect_rpc_list_models(&json(r#"{}"#)).is_empty());
    }

    #[test]
    fn exec_help_parses_models_customs_details_and_default() {
        let help = "\
Usage: droid exec [OPTIONS] [PROMPT]...

Available Models:
  auto                                          Auto Model
  claude-fable-5.1                              Fable 5.1
  gemini-4-argon                                Gemini 4 Argon
  gpt-6-sol                                     GPT-6 Sol (default)
  deepseek-v4-flash-0731                        DeepSeek V4 Flash 0731 [Deprecated]

Custom Models:
  custom:opencode-go-deepseek-v4-1-flash-fast   OpenCode Go · DeepSeek V4.1 Flash Fast

Model details:
  - Auto Model: supports reasoning: No; supported: [none]; default: none
  - Fable 5.1: supports reasoning: Yes; supported: [off, low, medium, high, xhigh, max]; default: high
  - Gemini 4 Argon: supports reasoning: Yes; supported: [low, medium, high]; default: medium
  - GPT-6 Sol: supports reasoning: Yes; supported: [none, low, medium, high, xhigh, max]; default: medium
  - DeepSeek V4 Flash 0731 [Deprecated]: supports reasoning: Yes; supported: [off, low, high, max]; default: high
  - Custom: supports reasoning: No; supported: [none]; default: none

Pinning the Latest Model:
  Any model flag also accepts a tier alias:
    anthropic-latest-{premium,balanced,medium,fast}
";
        let catalog = parse_exec_help_models(help);
        assert_eq!(catalog.default_model.as_deref(), Some("gpt-6-sol"));
        assert_eq!(
            row(&catalog.models, "gpt-6-sol").display_name.as_deref(),
            Some("GPT-6 Sol")
        );
        assert_eq!(
            row(&catalog.models, "gpt-6-sol").reasoning_efforts,
            vec!["none", "low", "medium", "high", "xhigh", "max"]
        );
        assert_eq!(
            row(&catalog.models, "gemini-4-argon").reasoning_efforts,
            vec!["low", "medium", "high"]
        );
        assert_eq!(
            row(&catalog.models, "auto").reasoning_efforts,
            Vec::<String>::new()
        );
        assert_eq!(
            row(&catalog.models, "claude-fable-5.1").reasoning_efforts,
            vec!["off", "low", "medium", "high", "xhigh", "max"]
        );
        let deprecated = row(&catalog.models, "deepseek-v4-flash-0731");
        assert_eq!(
            deprecated.display_name.as_deref(),
            Some("DeepSeek V4 Flash 0731 [Deprecated]")
        );
        assert_eq!(
            deprecated.reasoning_efforts,
            vec!["off", "low", "high", "max"]
        );
        assert_eq!(
            row(
                &catalog.models,
                "custom:opencode-go-deepseek-v4-1-flash-fast"
            )
            .id,
            "custom:opencode-go-deepseek-v4-1-flash-fast"
        );
        // Sections after the model blocks never leak in as rows.
        assert!(!catalog
            .models
            .iter()
            .any(|candidate| candidate.id.contains("latest")));
    }
}
