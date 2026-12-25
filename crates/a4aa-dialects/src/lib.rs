//! `a4aa-dialects` — a convenience registry over the workspace's
//! `a4aa-<agent>` dialect crates.
//!
//! This crate exists for **multi-agent hosts** that need runtime lookup by
//! dialect name (for example a `--dialect <name>` flag), including the
//! adapter-owned card and raw context/hook/statistics surfaces. It pulls in
//! every adapter crate, so depending on it compiles all dialect descriptors into
//! the binary.
//!
//! **Single-agent hosts should not use this crate.** A host that only ever
//! drives Pi depends on `a4aa-pi` alone and calls `a4aa_pi::adapt(&set)` —
//! that keeps the dependency graph (and compile time) at exactly one
//! descriptor. Nothing in `a4aa` core requires this registry.

pub mod freshness;

use a4aa::card::AgentCard;
use a4aa::context::ContextSurface;
use a4aa::hooks::RawHookSurface;
use a4aa::native::NativeCapability;
use a4aa::stats::StatisticsSurface;
use a4aa::Dialect;

/// `(name, descriptor)` pairs for every adapter crate in the workspace.
/// Names match each adapter's `Dialect::id`.
static DIALECTS: &[(&str, &Dialect)] = &[
    ("antigravity", a4aa_antigravity::dialect()),
    ("claude", a4aa_claude::dialect()),
    ("codex", a4aa_codex::dialect()),
    ("commandcode", a4aa_command_code::dialect()),
    ("copilot", a4aa_copilot::dialect()),
    ("cursor", a4aa_cursor::dialect()),
    ("devin", a4aa_devin::dialect()),
    ("dsh", a4aa_dsh::dialect()),
    ("factory", a4aa_factory::dialect()),
    ("grok", a4aa_grok::dialect()),
    ("hermes", a4aa_hermes::dialect()),
    ("kilocode", a4aa_kilo_code::dialect()),
    ("kimicode", a4aa_kimi_code::dialect()),
    ("kiro", a4aa_kiro::dialect()),
    ("openclaw", a4aa_open_claw::dialect()),
    ("opencode", a4aa_opencode::dialect()),
    ("pi", a4aa_pi::dialect()),
];

/// Look a dialect up by id (`"codex"`, `"pi"`, `"generic"`, ...). Returns
/// `None` for agents with no adapter crate in this workspace — callers
/// should report the unknown name rather than guessing.
pub fn dialect(name: &str) -> Option<&'static Dialect> {
    if name == "generic" {
        static GENERIC: Dialect = Dialect::generic();
        return Some(&GENERIC);
    }
    DIALECTS.iter().find(|(n, _)| *n == name).map(|(_, d)| *d)
}

/// Every `(name, descriptor)` pair, plus the portable `generic` baseline.
/// Useful for listing `--dialect` choices in host CLIs.
pub fn all() -> impl Iterator<Item = (&'static str, &'static Dialect)> {
    static GENERIC: Dialect = Dialect::generic();
    DIALECTS
        .iter()
        .copied()
        .chain(std::iter::once(("generic", &GENERIC as &'static Dialect)))
}

/// `(name, card)` pairs — every adapter crate in [`DIALECTS`] publishes an
/// [`AgentCard`]; only the portable `generic` baseline has none.
static CARDS: &[(&str, &AgentCard)] = &[
    ("antigravity", a4aa_antigravity::card()),
    ("claude", a4aa_claude::card()),
    ("codex", a4aa_codex::card()),
    ("commandcode", a4aa_command_code::card()),
    ("copilot", a4aa_copilot::card()),
    ("cursor", a4aa_cursor::card()),
    ("devin", a4aa_devin::card()),
    ("dsh", a4aa_dsh::card()),
    ("factory", a4aa_factory::card()),
    ("grok", a4aa_grok::card()),
    ("hermes", a4aa_hermes::card()),
    ("kilocode", a4aa_kilo_code::card()),
    ("kimicode", a4aa_kimi_code::card()),
    ("kiro", a4aa_kiro::card()),
    ("openclaw", a4aa_open_claw::card()),
    ("opencode", a4aa_opencode::card()),
    ("pi", a4aa_pi::card()),
];

/// Look an agent's card up by id. `None` for `generic` and unknown names —
/// callers fall back to `dialect(name)` for write-surface knowledge.
pub fn card(name: &str) -> Option<&'static AgentCard> {
    CARDS.iter().find(|(n, _)| *n == name).map(|(_, c)| *c)
}

/// Resolve the same aliases used by execution, without launching a session.
pub fn hook_ops(name: &str) -> Option<&'static dyn a4aa::hooks::HookOps> {
    let id = if name == "generic" || name == "kimi" {
        name
    } else {
        card_by_alias(name)?.id
    };
    a4aa::hooks::operator(id)
}

pub fn artifact_ops(name: &str) -> Option<&'static dyn a4aa::artifact::ArtifactOps> {
    Some(card_by_alias(name)?)
}

/// Restricted fresh, tool-disabled launch evidence for a published card.
pub fn review_ops(name: &str) -> Option<&'static dyn a4aa::review::ReviewOps> {
    Some(card_by_alias(name)?)
}

/// Resolve a published card id or its established CLI target spelling.
/// The returned spec is sanitized; host inheritance requires a separate
/// explicit grant through the returned card.
pub fn by_id_or_alias(id: &str) -> Option<(&'static AgentCard, a4aa::AgentSpec, &'static Dialect)> {
    let card = card_by_alias(id)?;
    Some((card, card.spec(), card.dialect))
}

fn card_by_alias(id: &str) -> Option<&'static AgentCard> {
    card(match id {
        "claude-code" => "claude",
        "deepseek-harness" => "dsh",
        "kilo-code" => "kilocode",
        "kimi-code" => "kimicode",
        "command-code" => "commandcode",
        "open-claw" => "openclaw",
        canonical => canonical,
    })
}

/// Every published `(name, card)` pair.
pub fn cards() -> impl Iterator<Item = (&'static str, &'static AgentCard)> {
    CARDS.iter().copied()
}

/// `(name, raw context surface)` for every adapter crate.
static CONTEXTS: &[(&str, ContextSurface)] = &[
    ("antigravity", a4aa_antigravity::CONTEXT),
    ("claude", a4aa_claude::CONTEXT),
    ("codex", a4aa_codex::CONTEXT),
    ("commandcode", a4aa_command_code::CONTEXT),
    ("copilot", a4aa_copilot::CONTEXT),
    ("cursor", a4aa_cursor::CONTEXT),
    ("devin", a4aa_devin::CONTEXT),
    ("dsh", a4aa_dsh::CONTEXT),
    ("factory", a4aa_factory::CONTEXT),
    ("grok", a4aa_grok::CONTEXT),
    ("hermes", a4aa_hermes::CONTEXT),
    ("kilocode", a4aa_kilo_code::CONTEXT),
    ("kimicode", a4aa_kimi_code::CONTEXT),
    ("kiro", a4aa_kiro::CONTEXT),
    ("openclaw", a4aa_open_claw::CONTEXT),
    ("opencode", a4aa_opencode::CONTEXT),
    ("pi", a4aa_pi::CONTEXT),
];

/// Look an agent's raw context surface up by id.
pub fn context(name: &str) -> Option<ContextSurface> {
    CONTEXTS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, surface)| *surface)
}

/// Every published `(name, raw context surface)` pair.
pub fn contexts() -> impl Iterator<Item = (&'static str, ContextSurface)> {
    CONTEXTS.iter().copied()
}

/// `(name, raw hook surface)` for every adapter crate.
static HOOKS: &[(&str, RawHookSurface)] = &[
    ("antigravity", a4aa_antigravity::HOOKS),
    ("claude", a4aa_claude::HOOKS),
    ("codex", a4aa_codex::HOOKS),
    ("commandcode", a4aa_command_code::HOOKS),
    ("copilot", a4aa_copilot::HOOKS),
    ("cursor", a4aa_cursor::HOOKS),
    ("devin", a4aa_devin::HOOKS),
    ("dsh", a4aa_dsh::HOOKS),
    ("factory", a4aa_factory::HOOKS),
    ("grok", a4aa_grok::HOOKS),
    ("hermes", a4aa_hermes::HOOKS),
    ("kilocode", a4aa_kilo_code::HOOKS),
    ("kimicode", a4aa_kimi_code::HOOKS),
    ("kiro", a4aa_kiro::HOOKS),
    ("openclaw", a4aa_open_claw::HOOKS),
    ("opencode", a4aa_opencode::HOOKS),
    ("pi", a4aa_pi::HOOKS),
];

/// Look an agent's raw hook surface up by id.
pub fn hooks(name: &str) -> Option<RawHookSurface> {
    HOOKS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, surface)| *surface)
}

/// Every published `(name, raw hook surface)` pair.
pub fn hook_surfaces() -> impl Iterator<Item = (&'static str, RawHookSurface)> {
    HOOKS.iter().copied()
}

/// `(name, native statistics surface)` for every adapter crate.
static STATISTICS: &[(&str, StatisticsSurface)] = &[
    ("antigravity", a4aa_antigravity::STATISTICS),
    ("claude", a4aa_claude::STATISTICS),
    ("codex", a4aa_codex::STATISTICS),
    ("commandcode", a4aa_command_code::STATISTICS),
    ("copilot", a4aa_copilot::STATISTICS),
    ("cursor", a4aa_cursor::STATISTICS),
    ("devin", a4aa_devin::STATISTICS),
    ("dsh", a4aa_dsh::STATISTICS),
    ("factory", a4aa_factory::STATISTICS),
    ("grok", a4aa_grok::STATISTICS),
    ("hermes", a4aa_hermes::STATISTICS),
    ("kilocode", a4aa_kilo_code::STATISTICS),
    ("kimicode", a4aa_kimi_code::STATISTICS),
    ("kiro", a4aa_kiro::STATISTICS),
    ("openclaw", a4aa_open_claw::STATISTICS),
    ("opencode", a4aa_opencode::STATISTICS),
    ("pi", a4aa_pi::STATISTICS),
];

/// Look an agent's native statistics surface up by id.
pub fn statistics(name: &str) -> Option<StatisticsSurface> {
    STATISTICS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, surface)| *surface)
}

/// Every published `(name, native statistics surface)` pair.
pub fn statistics_surfaces() -> impl Iterator<Item = (&'static str, StatisticsSurface)> {
    STATISTICS.iter().copied()
}

/// `(name, native-capability table)` for every adapter crate.
static NATIVES: &[(&str, &NativeCapability)] = &[
    ("antigravity", a4aa_antigravity::native()),
    ("claude", a4aa_claude::native()),
    ("codex", a4aa_codex::native()),
    ("commandcode", a4aa_command_code::native()),
    ("copilot", a4aa_copilot::native()),
    ("cursor", a4aa_cursor::native()),
    ("devin", a4aa_devin::native()),
    ("dsh", a4aa_dsh::native()),
    ("factory", a4aa_factory::native()),
    ("grok", a4aa_grok::native()),
    ("hermes", a4aa_hermes::native()),
    ("kilocode", a4aa_kilo_code::native()),
    ("kimicode", a4aa_kimi_code::native()),
    ("kiro", a4aa_kiro::native()),
    ("openclaw", a4aa_open_claw::native()),
    ("opencode", a4aa_opencode::native()),
    ("pi", a4aa_pi::native()),
];

/// Look a dialect's native-capability table up by id.
pub fn native(name: &str) -> Option<&'static NativeCapability> {
    NATIVES.iter().find(|(n, _)| *n == name).map(|(_, t)| *t)
}

/// Every published `(name, native-capability table)` pair.
pub fn natives() -> impl Iterator<Item = (&'static str, &'static NativeCapability)> {
    NATIVES.iter().copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_aliases_and_canonical_ids_resolve_the_same_sanitized_card() {
        for (id, expected) in cards().chain(
            [
                ("claude-code", "claude"),
                ("deepseek-harness", "dsh"),
                ("kilo-code", "kilocode"),
                ("kimi-code", "kimicode"),
                ("command-code", "commandcode"),
                ("open-claw", "openclaw"),
            ]
            .map(|(alias, canonical)| (alias, card(canonical).unwrap())),
        ) {
            let (card, spec, dialect) = by_id_or_alias(id).unwrap();
            assert!(std::ptr::eq(card, expected));
            assert_eq!(spec, expected.spec());
            assert!(matches!(
                spec.command.env,
                a4aa::EnvPolicy::Sanitized { .. }
            ));
            assert!(std::ptr::eq(dialect, expected.dialect));
        }
        assert!(by_id_or_alias("generic").is_none());
        assert!(by_id_or_alias("unregistered-agent").is_none());
    }

    #[test]
    fn lookup_returns_the_adapter_crate_descriptor() {
        assert_eq!(dialect("pi").map(|d| d.id), Some("pi"));
        assert_eq!(dialect("codex").map(|d| d.id), Some("codex"));
        assert_eq!(dialect("generic").map(|d| d.id), Some("generic"));
        assert!(dialect("no-such-agent").is_none());
    }

    #[test]
    fn all_covers_every_adapter_plus_generic() {
        let mut names: Vec<_> = all().map(|(n, _)| n).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "antigravity",
                "claude",
                "codex",
                "commandcode",
                "copilot",
                "cursor",
                "devin",
                "dsh",
                "factory",
                "generic",
                "grok",
                "hermes",
                "kilocode",
                "kimicode",
                "kiro",
                "openclaw",
                "opencode",
                "pi",
            ]
        );
        for (name, d) in all() {
            assert_eq!(name, d.id);
        }
    }

    #[test]
    fn cards_match_their_dialects() {
        for (name, card) in cards() {
            assert_eq!(name, card.id);
            assert_eq!(dialect(name).map(|d| d.id), Some(card.dialect.id));
        }
        for (name, _) in all() {
            if name == "generic" {
                continue;
            }
            assert!(card(name).is_some(), "{name} has a dialect but no card");
        }
    }

    #[test]
    fn every_card_publishes_a_dated_native_capability_table() {
        let mut names: Vec<_> = natives().map(|(n, _)| n).collect();
        names.sort_unstable();
        let mut cards: Vec<_> = cards().map(|(n, _)| n).collect();
        cards.sort_unstable();
        assert_eq!(
            names, cards,
            "native tables must cover every published card"
        );
        for (name, table) in natives() {
            assert!(
                table.date_is_iso(),
                "{name} last_verified {:?} is not YYYY-MM-DD",
                table.last_verified
            );
            assert_eq!(
                native(name).map(|t| t.last_verified),
                Some(table.last_verified)
            );
        }
    }
}

#[cfg(test)]
mod raw_surface_registry_tests {
    use super::*;

    #[test]
    fn raw_registries_cover_every_card_and_project_the_same_surfaces() {
        for (name, card) in cards() {
            let context = context(name).expect("context surface registered");
            assert_eq!(context.roots, card.history);
            let hooks = hooks(name).expect("hook surface registered");
            a4aa::hooks::validate_raw_hook_surface(&hooks).unwrap();
            assert_eq!(hooks.surface, card.dialect.hooks);
            let statistics = statistics(name).expect("statistics surface registered");
            a4aa::stats::validate_statistics_surface(&statistics, &context).unwrap();
            assert_eq!(statistics.live, card.usage.live);
            assert_eq!(statistics.transcript, card.usage.transcript);
            assert_eq!(statistics.hosted, card.usage.hosted);
        }
        assert_eq!(contexts().count(), cards().count());
        assert_eq!(hook_surfaces().count(), cards().count());
        assert_eq!(statistics_surfaces().count(), cards().count());
    }
}
