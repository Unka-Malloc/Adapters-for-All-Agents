//! Pure model-catalog request builders and response parsers for Codex App Server.

use super::limits::{METHOD_MODEL_LIST, METHOD_RATE_LIMITS_READ};
use super::model::ProtocolFailure;
use super::reserve::LUNA_RESERVE_MODEL;
use a4aa::catalog::CatalogModelRow;
use serde_json::{json, Map, Value};

pub const MAX_MODELS: usize = 256;

/// One visible model entry returned by `model/list`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CodexModelDescriptor {
    pub id: String,
    pub display_name: Option<String>,
    pub reasoning_efforts: Vec<String>,
    pub default_reasoning_effort: Option<String>,
    pub is_default: bool,
    pub ephemeral: bool,
}

impl CodexModelDescriptor {
    /// Convert into the shared `a4aa` catalog row representation.
    pub fn to_catalog_row(&self) -> CatalogModelRow {
        CatalogModelRow {
            id: self.id.clone(),
            display_name: self.display_name.clone(),
            provider_id: None,
            reasoning_efforts: self.reasoning_efforts.clone(),
        }
    }
}

/// Parsed `model/list` catalog together with its default model selection.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CodexModelCatalog {
    pub default_model: Option<String>,
    pub models: Vec<CodexModelDescriptor>,
}

impl CodexModelCatalog {
    /// Convert every descriptor into [`CatalogModelRow`].
    pub fn into_catalog_rows(self) -> Vec<CatalogModelRow> {
        self.models
            .into_iter()
            .map(|model| model.to_catalog_row())
            .collect()
    }
}

/// Build an outbound `account/rateLimits/read` JSON-RPC request.
pub fn rate_limits_request(request_id: i64, supports_luna_reserve: bool) -> Value {
    let params = if supports_luna_reserve {
        json!({"supportsLunaReserve": true})
    } else {
        Value::Null
    };
    json!({
        "id": request_id,
        "method": METHOD_RATE_LIMITS_READ,
        "params": params,
    })
}

/// Build an outbound `model/list` JSON-RPC request.
pub fn model_list_request(request_id: i64) -> Value {
    json!({
        "id": request_id,
        "method": METHOD_MODEL_LIST,
        "params": {"includeHidden": false, "limit": MAX_MODELS},
    })
}

/// Parse a `model/list` JSON-RPC `result` object into [`CatalogModelRow`] items,
/// synthesizing `gpt-reserve` when `reserve_available` is true and no explicit
/// `gpt-reserve` row is already present.
pub fn parse_model_list_response(
    result: &Value,
    reserve_available: bool,
) -> Result<Vec<CatalogModelRow>, ProtocolFailure> {
    parse_model_list_catalog(result, reserve_available).map(CodexModelCatalog::into_catalog_rows)
}

/// Parse a `model/list` JSON-RPC `result` object into rich [`CodexModelCatalog`]
/// descriptors, preserving default model, default effort, and ephemeral flags.
pub fn parse_model_list_catalog(
    result: &Value,
    reserve_available: bool,
) -> Result<CodexModelCatalog, ProtocolFailure> {
    let models = result
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(invalid_catalog_failure)?;

    let mut parsed = models
        .iter()
        .filter_map(|entry| parse_model_entry(entry, reserve_available))
        .take(MAX_MODELS)
        .collect::<Vec<_>>();

    if reserve_available
        && !parsed
            .iter()
            .any(|model| model.id.eq_ignore_ascii_case(LUNA_RESERVE_MODEL))
        && parsed.len() < MAX_MODELS
    {
        parsed.push(CodexModelDescriptor {
            id: LUNA_RESERVE_MODEL.to_owned(),
            display_name: Some("GPT Reserve".to_owned()),
            reasoning_efforts: Vec::new(),
            default_reasoning_effort: None,
            is_default: false,
            ephemeral: true,
        });
    }

    if parsed.is_empty() {
        return Err(invalid_catalog_failure());
    }

    let default_model = parsed
        .iter()
        .find(|model| model.is_default)
        .map(|model| model.id.clone());

    Ok(CodexModelCatalog {
        default_model,
        models: parsed,
    })
}

/// Project a `model/list` JSON-RPC `result` object into a normalized JSON
/// directory payload, synthesizing `gpt-reserve` when `reserve_available`.
pub fn project_model_list_response(
    result: &Value,
    reserve_available: bool,
) -> Result<Value, ProtocolFailure> {
    let catalog = parse_model_list_catalog(result, reserve_available)?;
    let models = catalog
        .models
        .iter()
        .map(|model| {
            let mut obj = Map::new();
            obj.insert("name".into(), Value::String(model.id.clone()));
            obj.insert(
                "displayName".into(),
                Value::String(
                    model
                        .display_name
                        .clone()
                        .unwrap_or_else(|| model.id.clone()),
                ),
            );
            obj.insert(
                "reasoningEfforts".into(),
                Value::Array(
                    model
                        .reasoning_efforts
                        .iter()
                        .map(|effort| Value::String(effort.clone()))
                        .collect(),
                ),
            );
            if let Some(default_effort) = &model.default_reasoning_effort {
                obj.insert(
                    "defaultReasoningEffort".into(),
                    Value::String(default_effort.clone()),
                );
            }
            obj.insert("isDefault".into(), Value::Bool(model.is_default));
            if model.ephemeral {
                obj.insert("ephemeral".into(), Value::Bool(true));
            }
            Value::Object(obj)
        })
        .collect::<Vec<_>>();

    Ok(json!({
        "schemaVersion": 1,
        "status": "available",
        "source": "codex-app-server",
        "defaultModel": catalog.default_model.unwrap_or_default(),
        "models": models,
        "diagnostics": []
    }))
}

fn parse_model_entry(entry: &Value, reserve_available: bool) -> Option<CodexModelDescriptor> {
    let name = entry.get("model")?.as_str()?.trim();
    if name.is_empty() || name.len() > 256 {
        return None;
    }
    let is_reserve = name.eq_ignore_ascii_case(LUNA_RESERVE_MODEL);
    if is_reserve && !reserve_available {
        return None;
    }
    if entry.get("hidden").and_then(Value::as_bool) == Some(true)
        && !(reserve_available && is_reserve)
    {
        return None;
    }
    let display_name = entry
        .get("displayName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.len() <= 256)
        .map(str::to_owned);
    let reasoning_efforts = entry
        .get("supportedReasoningEfforts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|effort| effort.get("reasoningEffort").and_then(Value::as_str))
        .map(str::trim)
        .filter(|effort| !effort.is_empty() && effort.len() <= 32)
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let default_reasoning_effort = entry
        .get("defaultReasoningEffort")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|effort| !effort.is_empty() && effort.len() <= 32)
        .map(str::to_owned);
    let is_default = !is_reserve && entry.get("isDefault").and_then(Value::as_bool) == Some(true);

    Some(CodexModelDescriptor {
        id: name.to_owned(),
        display_name,
        reasoning_efforts,
        default_reasoning_effort,
        is_default,
        ephemeral: reserve_available && is_reserve,
    })
}

fn invalid_catalog_failure() -> ProtocolFailure {
    ProtocolFailure::new(
        "codex_model_catalog_invalid",
        "Codex app-server returned an invalid model catalog response.",
        METHOD_MODEL_LIST,
    )
}
