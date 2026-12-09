//! Parse the native `models` table and explicit config selection.

pub use a4aa::catalog::ParsedModelCatalog as DevinModelsCatalog;
use a4aa::catalog::{model_name, CatalogModelRow, Value};
use std::collections::{BTreeMap, HashSet};

const EFFORTS: &[&str] = &["minimal", "low", "medium", "high", "xhigh", "max"];

fn split_effort(id: &str) -> (String, Option<&str>) {
    let (stem, speed) = ["-fast", "-lightning"]
        .into_iter()
        .find_map(|speed| id.strip_suffix(speed).map(|stem| (stem, speed)))
        .unwrap_or((id, ""));
    if let Some((base, level)) = stem.rsplit_once('-') {
        if !base.is_empty() && EFFORTS.contains(&level) {
            return (format!("{base}{speed}"), Some(level));
        }
    }
    (id.into(), None)
}

fn display_name(label: &str, effort: Option<&str>) -> String {
    if let (Some(effort), Some((stem, tail))) = (effort, label.rsplit_once(char::is_whitespace)) {
        if tail.eq_ignore_ascii_case(effort) {
            return stem.trim_end().into();
        }
        if tail.eq_ignore_ascii_case("fast") || tail.eq_ignore_ascii_case("lightning") {
            if let Some((base, level)) = stem.trim_end().rsplit_once(char::is_whitespace) {
                if level.eq_ignore_ascii_case(effort) {
                    return format!("{} {tail}", base.trim_end());
                }
            }
        }
    }
    label.into()
}

pub fn parse_models_output(raw: &str) -> DevinModelsCatalog {
    let mut models = BTreeMap::<String, CatalogModelRow>::new();
    let mut fusion_sidekicks = BTreeMap::<String, Vec<String>>::new();
    let mut seen_pairs = HashSet::new();
    for line in raw.lines() {
        let Some(row) = line.strip_prefix("  ") else {
            continue;
        };
        if row.starts_with(char::is_whitespace) || row.starts_with("aliases:") {
            continue;
        }
        let Some((id, rest)) = row.split_once(char::is_whitespace) else {
            continue;
        };
        if rest.trim().is_empty() || id.contains('(') || model_name(id).is_none() {
            continue;
        }
        if let Some(body) = id.strip_prefix("fusion-") {
            if let Some((lead, sidekick)) = body.split_once("-sidekick-") {
                if !lead.is_empty() && !sidekick.is_empty() && seen_pairs.insert((lead, sidekick)) {
                    fusion_sidekicks
                        .entry(lead.into())
                        .or_default()
                        .push(sidekick.into());
                }
            }
            continue;
        }
        let (id, effort) = split_effort(id);
        let row = models
            .entry(id.to_ascii_lowercase())
            .or_insert_with(|| CatalogModelRow {
                id,
                display_name: None,
                provider_id: Some("devin".into()),
                reasoning_efforts: Vec::new(),
            });
        if row.display_name.is_none() || effort.is_none() {
            if let Some(label) = rest.split('[').next().and_then(model_name) {
                row.display_name = Some(display_name(label, effort));
            }
        }
        if let Some(level) = effort {
            if !row.reasoning_efforts.iter().any(|s| s == level) {
                row.reasoning_efforts.push(level.into());
            }
        }
    }
    DevinModelsCatalog {
        models: models.into_values().collect(),
        fusion_sidekicks,
    }
}

/// Read only the three explicit selection keys, in native priority order.
pub fn configured_default_model_from_config_json(doc: &Value) -> Option<String> {
    ["model", "defaultModel", "default_model"]
        .iter()
        .find_map(|key| {
            doc.get(*key)?
                .as_str()
                .and_then(model_name)
                .map(str::to_owned)
        })
}
