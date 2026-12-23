//! Dynamic DeepSeek Harness model discovery from live ACP `session/new`
//! payloads and on-disk profile/plugin declarations.
//!
//! No model identifiers or fallback catalogs are hardcoded here: unconfigured
//! installations return an empty list.

use crate::providers_from_config_options;
use a4aa::catalog::{model_name, CatalogModelRow};
use a4aa::route::{discover_dsh_providers_in, resolve_dsh_route_in};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;

/// Extract selectable models from a `dsh acp` `session/new` response payload.
///
/// Reads grouped `configOptions` via [`providers_from_config_options`] and also
/// merges any standard ACP `models.availableModels` entries when present.
pub fn collect_session_models(session_payload: &Value) -> Vec<CatalogModelRow> {
    let mut rows = Vec::new();
    let mut index_by_key: HashMap<(String, String), usize> = HashMap::new();

    for provider in providers_from_config_options(&session_payload["configOptions"]) {
        let provider_id = (!provider.id.trim().is_empty()).then(|| provider.id.trim().to_owned());
        for model in provider.models {
            let Some(id) = model_name(&model.id).map(str::to_owned) else {
                continue;
            };
            let display_name = model_name(&model.name).map(str::to_owned);
            upsert_row(
                &mut rows,
                &mut index_by_key,
                CatalogModelRow {
                    id,
                    display_name,
                    provider_id: provider_id.clone(),
                    reasoning_efforts: Vec::new(),
                },
            );
        }
    }

    let available = session_payload
        .pointer("/models/availableModels")
        .or_else(|| session_payload.get("availableModels"))
        .and_then(Value::as_array);
    if let Some(entries) = available {
        for entry in entries {
            let Some(id) = entry
                .get("modelId")
                .or_else(|| entry.get("id"))
                .and_then(Value::as_str)
                .and_then(model_name)
                .map(str::to_owned)
            else {
                continue;
            };
            let display_name = entry
                .get("name")
                .or_else(|| entry.get("displayName"))
                .and_then(Value::as_str)
                .and_then(model_name)
                .map(str::to_owned);
            let provider_id = entry
                .get("providerId")
                .or_else(|| entry.get("provider"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let reasoning_efforts = entry
                .get("reasoningEfforts")
                .or_else(|| entry.get("supportedReasoningEfforts"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>();
            upsert_row(
                &mut rows,
                &mut index_by_key,
                CatalogModelRow {
                    id,
                    display_name,
                    provider_id,
                    reasoning_efforts,
                },
            );
        }
    }

    rows
}

/// Discover configured DSH models under `home` without spawning a subprocess.
///
/// Inspects `<home>/.dsh/profiles/*/cordis.patch.yml` and installed `dsh-llm-*`
/// plugins via [`discover_dsh_providers_in`] and [`resolve_dsh_route_in`].
/// Returns an empty vector when nothing is configured on disk — never a
/// hardcoded fallback catalog.
pub fn collect_configured_models_in(home: &Path, lane: Option<&str>) -> Vec<CatalogModelRow> {
    let mut rows = Vec::new();
    let mut index_by_key: HashMap<(String, String), usize> = HashMap::new();

    for provider in discover_dsh_providers_in(home) {
        let Some(route) = resolve_dsh_route_in(home, &provider, lane) else {
            continue;
        };
        let ids = if !route.catalog.is_empty() {
            &route.catalog
        } else {
            &route.default_models
        };
        for raw_id in ids {
            let Some(id) = model_name(raw_id).map(str::to_owned) else {
                continue;
            };
            upsert_row(
                &mut rows,
                &mut index_by_key,
                CatalogModelRow {
                    id,
                    display_name: None,
                    provider_id: Some(route.provider.clone()),
                    reasoning_efforts: Vec::new(),
                },
            );
        }
    }

    rows
}

fn upsert_row(
    rows: &mut Vec<CatalogModelRow>,
    index_by_key: &mut HashMap<(String, String), usize>,
    row: CatalogModelRow,
) {
    let key = (
        row.provider_id
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase(),
        row.id.to_ascii_lowercase(),
    );
    if let Some(&idx) = index_by_key.get(&key) {
        let existing = &mut rows[idx];
        if existing.display_name.is_none() {
            existing.display_name = row.display_name;
        }
        for effort in row.reasoning_efforts {
            if !existing.reasoning_efforts.iter().any(|e| e == &effort) {
                existing.reasoning_efforts.push(effort);
            }
        }
        return;
    }
    let idx = rows.len();
    index_by_key.insert(key, idx);
    rows.push(row);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SESSION_NEW: &str = include_str!("../tests/fixtures/session_new_config_options.json");

    #[test]
    fn empty_home_returns_empty_configured_models() {
        let home = tempfile::tempdir().expect("temp home");
        assert!(collect_configured_models_in(home.path(), None).is_empty());
        assert!(collect_configured_models_in(home.path(), Some("sdk")).is_empty());
    }

    #[test]
    fn configured_models_read_cordis_patch_without_hardcoded_fallbacks() {
        let home = tempfile::tempdir().expect("temp home");
        let sdk_dir = home.path().join(".dsh/profiles/sdk");
        std::fs::create_dir_all(&sdk_dir).unwrap();
        std::fs::write(
            sdk_dir.join("cordis.patch.yml"),
            "\
plugins:
  \"@deepseek-ai/dsh-llm-pi-ai\":
    providers:
      custom-route:
        api: openai-completions
        baseURL: https://models.example.com/v1
        apiKeyEnv: CUSTOM_API_KEY
        models:
        - id: model-alpha
          name: Model Alpha
        - id: model-beta
          name: Model Beta
        - id: model-alpha
          name: Duplicate Alpha
",
        )
        .unwrap();

        let sdk_rows = collect_configured_models_in(home.path(), Some("sdk"));
        assert_eq!(
            sdk_rows,
            vec![
                CatalogModelRow {
                    id: "model-alpha".to_owned(),
                    display_name: None,
                    provider_id: Some("custom-route".to_owned()),
                    reasoning_efforts: Vec::new(),
                },
                CatalogModelRow {
                    id: "model-beta".to_owned(),
                    display_name: None,
                    provider_id: Some("custom-route".to_owned()),
                    reasoning_efforts: Vec::new(),
                },
            ]
        );
        assert!(collect_configured_models_in(home.path(), Some("acp")).is_empty());
    }

    #[test]
    fn collect_session_models_parses_config_options_and_available_models() {
        let payload: Value = serde_json::from_str(SESSION_NEW).expect("fixture");
        let rows = collect_session_models(&payload);
        assert_eq!(
            rows,
            vec![
                CatalogModelRow {
                    id: "deepseek-v4-flash".to_owned(),
                    display_name: Some("DeepSeek V4 Flash".to_owned()),
                    provider_id: Some("deepseek-official".to_owned()),
                    reasoning_efforts: Vec::new(),
                },
                CatalogModelRow {
                    id: "gpt-5.4".to_owned(),
                    display_name: Some("GPT-5.4".to_owned()),
                    provider_id: Some("command-code".to_owned()),
                    reasoning_efforts: Vec::new(),
                },
                CatalogModelRow {
                    id: "gpt-5.4-mini".to_owned(),
                    display_name: Some("GPT-5.4 Mini".to_owned()),
                    provider_id: Some("command-code".to_owned()),
                    reasoning_efforts: Vec::new(),
                },
            ]
        );

        let acp_payload = json!({
            "models": {
                "availableModels": [
                    {
                        "modelId": "reasoner-x",
                        "name": "Reasoner X",
                        "providerId": "custom-provider",
                        "reasoningEfforts": ["low", "high"]
                    }
                ]
            }
        });
        assert_eq!(
            collect_session_models(&acp_payload),
            vec![CatalogModelRow {
                id: "reasoner-x".to_owned(),
                display_name: Some("Reasoner X".to_owned()),
                provider_id: Some("custom-provider".to_owned()),
                reasoning_efforts: vec!["low".to_owned(), "high".to_owned()],
            }]
        );
    }
}
