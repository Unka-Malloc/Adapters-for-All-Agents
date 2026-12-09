//! Model references from Factory settings and its connected-provider cache.

use a4aa::catalog::{files::CatalogDirectory, model_name, CatalogModelRow, Value};
use std::{collections::BTreeMap, path::Path};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FactorySettingsCatalog {
    /// Preserve the configured spelling, including `custom:` when present.
    pub default_model: Option<String>,
    pub models: Vec<CatalogModelRow>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FactoryHomeCatalog {
    pub default_model: Option<String>,
    /// Deduplicated union of settings and cache rows, keyed by provider and id.
    pub models: Vec<CatalogModelRow>,
}

pub fn parse_factory_model_ref(raw: &str) -> Option<(Option<String>, String)> {
    let raw = raw.trim();
    let reference = raw.strip_prefix("custom:").unwrap_or(raw);
    let (provider, id) = match reference.split_once('/') {
        Some((provider, model)) => (Some(model_name(provider)?.to_owned()), model_name(model)?),
        None => (None, model_name(reference)?),
    };
    (id != "current-model" && model_name(raw).is_some()).then(|| (provider, id.to_owned()))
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
