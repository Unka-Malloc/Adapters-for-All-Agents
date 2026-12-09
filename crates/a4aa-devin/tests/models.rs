use a4aa_devin::models::{configured_default_model_from_config_json, parse_models_output};

#[test]
fn only_exactly_two_space_rows_enter_the_catalog() {
    let catalog = parse_models_output(concat!(
        "Available models\nFixture (fixture)\n",
        " one   Bad\n   three   Bad\n\tbad   Name\n",
        "  aliases: xy\n  (note)  not a model\n  only-an-id\n",
        "  a    Example A [test context]\r\n",
        "  b    [only metadata]\n",
    ));
    assert_eq!(catalog.models.len(), 2);
    assert_eq!(catalog.models[0].id, "a");
    assert_eq!(catalog.models[0].display_name.as_deref(), Some("Example A"));
    assert_eq!(catalog.models[0].provider_id.as_deref(), Some("devin"));
    assert_eq!(catalog.models[1].display_name, None);
}

#[test]
fn effort_rows_collapse_in_reported_order_but_speed_variants_stay_distinct() {
    let mut raw = String::new();
    for level in ["xhigh", "minimal", "low", "medium", "high", "max", "low"] {
        raw.push_str(&format!(
            "  sample-{level}   Sample {} [context]\n",
            level.to_uppercase()
        ));
    }
    raw.push_str(concat!(
        "  sample-high-fast   Sample Fast High [example]\n",
        "  sample-low-lightning   Sample Low Lightning\n",
        "  sample-high-alt   Different Model\n",
        "  sample-low-latency-high   Sample Low Latency High\n",
    ));
    let rows = parse_models_output(&raw).models;
    assert_eq!(rows.len(), 5);
    assert_eq!(
        rows[0].reasoning_efforts,
        ["xhigh", "minimal", "low", "medium", "high", "max"]
    );
    assert_eq!(rows[0].display_name.as_deref(), Some("Sample"));
    for (id, label, level) in [
        ("sample-fast", "Sample Fast", "high"),
        ("sample-lightning", "Sample Lightning", "low"),
        ("sample-low-latency", "Sample Low Latency", "high"),
    ] {
        let row = rows.iter().find(|row| row.id == id).unwrap();
        assert_eq!(row.display_name.as_deref(), Some(label));
        assert_eq!(row.reasoning_efforts, [level]);
    }
    assert!(rows
        .iter()
        .any(|r| r.id == "sample-high-alt" && r.reasoning_efforts.is_empty()));
}

#[test]
fn fusion_rows_keep_lead_effort_and_deduplicate_reported_sidekicks_in_order() {
    let catalog = parse_models_output(concat!(
        "  fusion-lead-high-sidekick-z   Pair\n",
        "  fusion-lead-high-sidekick-a   Pair\n",
        "  fusion-lead-high-sidekick-z   Pair\n",
        "  fusion-lead-fast-sidekick-z   Pair\n",
        "  fusion-malformed   Not a flat model\n",
        "  fusion--sidekick-   Not a pair\n"
    ));
    assert!(catalog.models.is_empty());
    assert_eq!(catalog.fusion_sidekicks.len(), 2);
    assert_eq!(catalog.fusion_sidekicks["lead-high"], ["z", "a"]);
    assert_eq!(catalog.fusion_sidekicks["lead-fast"], ["z"]);
}

#[test]
fn config_uses_first_valid_explicit_key_and_ignores_other_fields() {
    for (raw, expected) in [
        (
            r#"{"model":" primary ","defaultModel":"second","default_model":"last"}"#,
            Some("primary"),
        ),
        (
            r#"{"model":42,"defaultModel":"second","default_model":"last"}"#,
            Some("second"),
        ),
        (
            r#"{"model":"$variable","defaultModel":"1.2.3","default_model":"last"}"#,
            Some("last"),
        ),
        (
            r#"{"model":"https://example.invalid","other":{"model":"nested"}}"#,
            None,
        ),
    ] {
        assert_eq!(
            configured_default_model_from_config_json(&raw.parse().unwrap()).as_deref(),
            expected
        );
    }
}
