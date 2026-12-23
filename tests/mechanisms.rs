//! Deterministic coverage for the mechanism layer: semantic declarations
//! in, agent-native artifact plans out — no agents, no disk. The engine
//! lives in `a4aa::dialect`; dialect-specific tests here exercise it
//! through the workspace's real `a4aa-<agent>` descriptor crates (dev-deps),
//! which is the same path a single-agent host takes.

use a4aa::{
    AdaptationPlan, ArtifactScope, CommandDecl, Dialect, HookDecl, HookEvent, HookIntent,
    MechanismSet, PermissionDecl, PluginDecl, RuleDecl, SkillDecl, SubagentDecl, Support,
    WriteMode,
};

fn hook(event: HookEvent, command: &str) -> HookDecl {
    HookDecl {
        event,
        command: command.to_owned(),
        intent: HookIntent::default(),
        matcher: None,
        timeout: None,
    }
}

fn support(plan: &AdaptationPlan, item: &str) -> Option<Support> {
    plan.report
        .iter()
        .find(|entry| entry.item == item)
        .map(|entry| entry.support)
}

#[test]
fn factory_mcp_uses_its_own_native_document() {
    let mut set = MechanismSet::default();
    set.mcp_servers
        .insert("fs".into(), serde_json::json!({"command": "fs-mcp"}));
    let plan = a4aa_factory::adapt(&set);
    assert_eq!(plan.artifacts.len(), 1);
    let artifact = &plan.artifacts[0];
    assert_eq!(artifact.scope, ArtifactScope::UserHome);
    assert_eq!(artifact.path, std::path::Path::new(".factory/mcp.json"));
    assert_eq!(artifact.mode, WriteMode::JsonMerge { at: String::new() });
    let fragment: serde_json::Value = serde_json::from_str(&artifact.content).unwrap();
    assert_eq!(
        fragment,
        serde_json::json!({"mcpServers":{"fs":{"command":"fs-mcp"}}})
    );
    assert_eq!(support(&plan, "mcp-servers"), Some(Support::Native));
    assert_eq!(
        a4aa_factory::NATIVE.config.settings,
        "{home}/.factory/settings.json"
    );
}

#[test]
fn kilo_nonempty_mechanisms_use_kilo_paths_and_merge_contracts() {
    let set: MechanismSet = serde_json::from_value(serde_json::json!({
        "hooks": [
            {"event":"session-start","command":"start.sh","intent":"notify"},
            {"event":"pre-tool-use","command":"guard.sh","intent":"notify"}
        ],
        "skills":[{"name":"audit","content":"Review."}],
        "commands":[{"name":"ship","content":"Ship."}],
        "subagents":[{"name":"reviewer","instructions":"Review."}],
        "plugins":[{"id":"extra","source":"extra.ts"}],
        "permissions":{"allow":["Shell(ls)"],"deny":["Shell(rm)"]},
        "mcpServers":{"local":{"command":"fixture-mcp"}}
    }))
    .unwrap();
    let plan = a4aa_dialects::dialect("kilocode").unwrap().adapt(&set);
    let hooks = plan
        .artifacts
        .iter()
        .find(|a| a.path == std::path::Path::new(".config/kilo/plugin/a4aa.js"))
        .unwrap();
    assert_eq!(hooks.scope, ArtifactScope::UserHome);
    for entry in [
        "session.created",
        "tool.execute.before",
        "start.sh",
        "guard.sh",
    ] {
        assert!(hooks.content.contains(entry), "missing {entry}");
    }
    for path in [
        ".kilo/skills/audit/SKILL.md",
        ".config/kilo/command/ship.md",
        ".config/kilo/agents/reviewer.md",
    ] {
        assert!(plan
            .artifacts
            .iter()
            .any(|a| a.path == std::path::Path::new(path) && a.scope == ArtifactScope::UserHome));
    }
    let config = |key: &str| {
        let artifact = plan
            .artifacts
            .iter()
            .find(|a| {
                a.path == std::path::Path::new(".config/kilo/kilo.json")
                    && matches!(&a.mode, WriteMode::JsonMerge { at } if at == key)
            })
            .unwrap();
        assert_eq!(artifact.scope, ArtifactScope::UserHome);
        serde_json::from_str::<serde_json::Value>(&artifact.content).unwrap()
    };
    // Kilo's native `permission` object is a per-tool action map; generic
    // allow/deny lists are unenforceable there, so the surface fails closed.
    assert_eq!(support(&plan, "permissions"), Some(Support::Unsupported));
    assert_eq!(config("")["mcp"]["local"]["command"], "fixture-mcp");
    for item in ["hooks.session-start", "hooks.pre-tool-use", "plugins.extra"] {
        assert_eq!(support(&plan, item), Some(Support::Adapted));
    }
    for item in [
        "skills.audit",
        "commands.ship",
        "subagents.reviewer",
        "mcp-servers",
    ] {
        assert_eq!(support(&plan, item), Some(Support::Native));
    }
}

// --------------------------- declaration serde ----------------------------

#[test]
fn mechanism_set_round_trips_json() {
    let json = serde_json::json!({
        "hooks": [{
            "event": "session-start",
            "command": "echo hi",
            "intent": "inject",
            "matcher": "Write|Edit",
            "timeout": 10
        }],
        "rules": [{"name": "core", "content": "Be brief."}],
        "skills": [{"name": "review", "content": "---\nname: review\n---\nbody"}],
        "commands": [{"name": "ship", "content": "Ship it.", "description": "d"}],
        "subagents": [{"name": "verifier", "instructions": "Verify.", "model": "m"}],
        "plugins": [{"id": "linter", "source": "marketplace/linter"}],
        "permissions": {"mode": "workspace-write", "allow": ["Shell(ls)"], "deny": []},
        "mcpServers": {"fs": {"command": "fs-mcp"}},
        "nativeProfile": "reviewer"
    });
    let set: MechanismSet = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(set.hooks.len(), 1);
    assert_eq!(set.hooks[0].intent, HookIntent::Inject);
    assert!(set.plugins[0].enabled);
    let value = serde_json::to_value(&set).unwrap();
    assert_eq!(value["hooks"][0]["event"], "session-start");
    assert_eq!(value["nativeProfile"], "reviewer");
}

#[test]
fn merge_replaces_named_items_and_dedupes_hooks() {
    let mut base = MechanismSet {
        rules: vec![RuleDecl {
            name: "core".into(),
            content: "old".into(),
        }],
        hooks: vec![hook(HookEvent::Stop, "a")],
        permissions: Some(PermissionDecl {
            mode: Some("default".into()),
            ..Default::default()
        }),
        native_profile: Some("a".into()),
        ..Default::default()
    };
    let overlay = MechanismSet {
        rules: vec![RuleDecl {
            name: "core".into(),
            content: "new".into(),
        }],
        hooks: vec![hook(HookEvent::Stop, "a"), hook(HookEvent::Stop, "b")],
        permissions: Some(PermissionDecl {
            mode: Some("workspace-write".into()),
            ..Default::default()
        }),
        native_profile: Some("b".into()),
        ..Default::default()
    };
    base.merge(overlay);
    assert_eq!(base.rules[0].content, "new");
    assert_eq!(base.hooks.len(), 2);
    assert_eq!(
        base.permissions.unwrap().mode.as_deref(),
        Some("workspace-write")
    );
    assert_eq!(base.native_profile.as_deref(), Some("b"));
}

#[test]
fn validate_rejects_empty_and_duplicate_names() {
    for set in [
        MechanismSet {
            rules: vec![RuleDecl {
                name: " ".into(),
                content: "x".into(),
            }],
            ..Default::default()
        },
        MechanismSet {
            subagents: vec![
                SubagentDecl {
                    name: "a".into(),
                    instructions: "i".into(),
                    ..Default::default()
                },
                SubagentDecl {
                    name: "a".into(),
                    instructions: "i".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
        MechanismSet {
            hooks: vec![hook(HookEvent::Stop, "  ")],
            ..Default::default()
        },
    ] {
        assert!(set.validate().is_err(), "{set:?}");
    }
    assert!(MechanismSet::default().validate().is_ok());
}

// ------------------------------ codex --------------------------------------

#[test]
fn codex_hooks_subagents_skills_native() {
    let set = MechanismSet {
        hooks: vec![
            hook(HookEvent::SessionStart, "session-start.sh"),
            hook(HookEvent::SessionEnd, "unsupported.sh"),
        ],
        subagents: vec![SubagentDecl {
            name: "reviewer".into(),
            description: Some("Reviews".into()),
            model: Some("gpt-6".into()),
            effort: Some("xhigh".into()),
            sandbox: Some("workspace-write".into()),
            instructions: "Review the diff.".into(),
        }],
        skills: vec![SkillDecl {
            name: "audit".into(),
            content: "SKILL".into(),
        }],
        native_profile: Some("reviewer".into()),
        ..Default::default()
    };
    let plan = a4aa_codex::adapt(&set);

    let hooks_artifact = plan
        .artifacts
        .iter()
        .find(|a| a.path.ends_with("hooks.json"))
        .expect("codex hooks artifact");
    assert_eq!(hooks_artifact.scope, ArtifactScope::UserHome);
    assert!(matches!(hooks_artifact.mode, WriteMode::JsonMerge { .. }));
    let fragment: serde_json::Value = serde_json::from_str(&hooks_artifact.content).unwrap();
    assert!(fragment["SessionStart"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap()
        .contains("session-start"));
    assert!(fragment.get("SessionEnd").is_none());

    let toml = plan
        .artifacts
        .iter()
        .find(|a| a.path.ends_with("agents/reviewer.toml"))
        .expect("codex subagent toml");
    assert!(toml.content.contains("model_reasoning_effort = \"xhigh\""));
    assert!(toml.content.contains("developer_instructions"));

    let skill = plan
        .artifacts
        .iter()
        .find(|a| a.path.ends_with("skills/audit/SKILL.md"))
        .expect("codex skill");
    assert_eq!(skill.content, "SKILL");

    assert_eq!(support(&plan, "hooks.session-start"), Some(Support::Native));
    assert_eq!(
        support(&plan, "hooks.session-end"),
        Some(Support::Unsupported)
    );
    assert_eq!(support(&plan, "subagents.reviewer"), Some(Support::Native));
    assert_eq!(support(&plan, "skills.audit"), Some(Support::Native));
    assert_eq!(support(&plan, "native-profile"), Some(Support::Native));
}

// ------------------------------ claude -------------------------------------

#[test]
fn claude_rules_permissions_commands_mcp_native() {
    let set = MechanismSet {
        rules: vec![RuleDecl {
            name: "core".into(),
            content: "Rules text.".into(),
        }],
        commands: vec![CommandDecl {
            name: "ship".into(),
            description: Some("Ship it".into()),
            content: "Do the shipping.".into(),
        }],
        subagents: vec![SubagentDecl {
            name: "worker".into(),
            instructions: "Work.".into(),
            ..Default::default()
        }],
        permissions: Some(PermissionDecl {
            mode: Some("default".into()),
            allow: vec!["Shell(ls)".into()],
            deny: vec!["Shell(rm)".into()],
            ..Default::default()
        }),
        mcp_servers: [("fs".to_owned(), serde_json::json!({"command": "fs-mcp"}))]
            .into_iter()
            .collect(),
        ..Default::default()
    };
    let plan = a4aa_claude::adapt(&set);

    let rules = plan
        .artifacts
        .iter()
        .find(|a| matches!(&a.mode, WriteMode::ManagedBlock { .. }))
        .expect("claude managed block");
    assert_eq!(rules.scope, ArtifactScope::Project);
    assert!(rules.path.ends_with("CLAUDE.md"));

    let perms = plan
        .artifacts
        .iter()
        .find(|a| a.path.ends_with(".claude/settings.json"))
        .expect("claude permissions merge");
    let fragment: serde_json::Value = serde_json::from_str(&perms.content).unwrap();
    assert_eq!(fragment["allow"][0], "Shell(ls)");

    let command = plan
        .artifacts
        .iter()
        .find(|a| a.path.ends_with("commands/ship.md"))
        .expect("claude command");
    assert!(command.content.contains("description: Ship it"));

    let sub = plan
        .artifacts
        .iter()
        .find(|a| a.path.ends_with("agents/worker.md"))
        .expect("claude subagent");
    assert!(sub.content.contains("name: worker"));

    let mcp = plan
        .artifacts
        .iter()
        .find(|a| a.path.ends_with(".mcp.json"))
        .expect("claude mcp merge");
    assert_eq!(mcp.scope, ArtifactScope::Project);

    assert_eq!(support(&plan, "rules.core"), Some(Support::Native));
    assert_eq!(support(&plan, "permissions"), Some(Support::Native));
    assert_eq!(support(&plan, "commands.ship"), Some(Support::Native));
    assert_eq!(support(&plan, "subagents.worker"), Some(Support::Native));
    assert_eq!(support(&plan, "mcp-servers"), Some(Support::Native));
}

// ------------------------------ cursor --------------------------------------

#[test]
fn cursor_flat_hooks_and_permissions() {
    let set = MechanismSet {
        hooks: vec![
            hook(HookEvent::UserPromptSubmit, "route.sh"),
            hook(HookEvent::PreToolUse, "guard.sh"),
        ],
        permissions: Some(PermissionDecl {
            mode: Some("yolo".into()),
            allow: vec!["Shell(ls)".into()],
            deny: vec![],
            ..Default::default()
        }),
        ..Default::default()
    };
    let plan = a4aa_cursor::adapt(&set);

    let artifact = plan
        .artifacts
        .iter()
        .find(|a| a.path.ends_with(".cursor/hooks.json"))
        .expect("cursor hooks artifact");
    let doc: serde_json::Value = serde_json::from_str(&artifact.content).unwrap();
    assert_eq!(doc["version"], 1);
    assert_eq!(doc["hooks"]["beforeSubmitPrompt"][0]["command"], "route.sh");
    assert_eq!(doc["hooks"]["preToolUse"][0]["command"], "guard.sh");

    let config = plan
        .artifacts
        .iter()
        .find(|a| a.path.ends_with("cli-config.json"))
        .expect("cursor permissions");
    assert!(config.content.contains("Shell(ls)"));

    assert_eq!(
        support(&plan, "hooks.user-prompt-submit"),
        Some(Support::Adapted)
    );
    assert_eq!(support(&plan, "hooks.pre-tool-use"), Some(Support::Adapted));
    assert_eq!(support(&plan, "permissions"), Some(Support::Native));
    assert_eq!(
        support(&plan, "permissions.mode"),
        Some(Support::Unsupported)
    );
}

// ---------------------------- antigravity ------------------------------------

#[test]
fn antigravity_named_bundle_and_unsupported_events() {
    let set = MechanismSet {
        hooks: vec![
            hook(HookEvent::SessionStart, "start.sh"),
            hook(HookEvent::PreToolUse, "guard.sh"),
            hook(HookEvent::PostToolUse, "after.sh"),
            hook(HookEvent::Stop, "receipt.sh"),
            hook(HookEvent::Notification, "note.sh"),
        ],
        rules: vec![RuleDecl {
            name: "project".into(),
            content: "Use the project rules.".into(),
        }],
        skills: vec![SkillDecl {
            name: "review".into(),
            content: "Review carefully.".into(),
        }],
        commands: vec![CommandDecl {
            name: "ship".into(),
            description: None,
            content: "Prepare a release.".into(),
        }],
        subagents: vec![SubagentDecl {
            name: "reviewer".into(),
            instructions: "Review changes.".into(),
            ..Default::default()
        }],
        permissions: Some(PermissionDecl {
            mode: Some("request-review".into()),
            allow: vec!["command(git)".into()],
            deny: vec![],
            ..Default::default()
        }),
        mcp_servers: [("fs".to_owned(), serde_json::json!({"command": "fs-mcp"}))]
            .into_iter()
            .collect(),
        ..Default::default()
    };
    let plan = a4aa_antigravity::adapt(&set);

    let artifact = plan
        .artifacts
        .iter()
        .find(|a| a.path.ends_with(".gemini/config/hooks.json"))
        .expect("antigravity bundle artifact");
    let doc: serde_json::Value = serde_json::from_str(&artifact.content).unwrap();
    assert_eq!(doc["a4aa"]["SessionStart"][0]["command"], "start.sh");
    assert_eq!(doc["a4aa"]["PreToolUse"][0]["command"], "guard.sh");
    assert_eq!(doc["a4aa"]["PostToolUse"][0]["command"], "after.sh");
    assert_eq!(doc["a4aa"]["Stop"][0]["command"], "receipt.sh");
    assert_eq!(doc["a4aa"]["enabled"], true);

    let settings = plan
        .artifacts
        .iter()
        .find(|a| a.path.ends_with(".gemini/config/mcp_config.json"))
        .expect("antigravity mcp merge");
    assert!(settings.content.contains("fs-mcp"));

    assert!(plan.artifacts.iter().any(|a| a.path.ends_with("GEMINI.md")));
    assert!(plan.artifacts.iter().any(|a| a
        .path
        .ends_with(".gemini/antigravity-cli/skills/review/SKILL.md")));
    assert!(plan
        .artifacts
        .iter()
        .any(|a| a.path.ends_with(".gemini/config/workflows/ship.md")));
    assert!(plan
        .artifacts
        .iter()
        .any(|a| a.path.ends_with(".gemini/config/agents/reviewer.md")));

    assert_eq!(
        support(&plan, "hooks.session-start"),
        Some(Support::Adapted)
    );
    assert_eq!(support(&plan, "hooks.pre-tool-use"), Some(Support::Adapted));
    assert_eq!(
        support(&plan, "hooks.post-tool-use"),
        Some(Support::Adapted)
    );
    assert_eq!(support(&plan, "hooks.stop"), Some(Support::Adapted));
    assert_eq!(
        support(&plan, "hooks.notification"),
        Some(Support::Unsupported)
    );
    assert_eq!(support(&plan, "rules.project"), Some(Support::Native));
    assert_eq!(support(&plan, "skills.review"), Some(Support::Native));
    assert_eq!(support(&plan, "commands.ship"), Some(Support::Native));
    assert_eq!(support(&plan, "subagents.reviewer"), Some(Support::Native));
    assert_eq!(support(&plan, "permissions"), Some(Support::Unsupported));
}

// -------------------------------- pi ---------------------------------------

#[test]
fn pi_hooks_become_extension_stub() {
    let set = MechanismSet {
        hooks: vec![
            HookDecl {
                intent: HookIntent::Notify,
                ..hook(HookEvent::SessionStart, "start.sh")
            },
            hook(HookEvent::PreToolUse, "guard.sh"),
        ],
        plugins: vec![PluginDecl {
            id: "extra".into(),
            source: Some("extra.ts".into()),
            ..Default::default()
        }],
        ..Default::default()
    };
    let plan = a4aa_pi::adapt(&set);

    let ext = plan
        .artifacts
        .iter()
        .find(|a| a.path.ends_with("extensions/a4aa.ts"))
        .expect("pi extension stub");
    assert!(ext.content.contains("pi.on('session_start'"));
    assert!(ext.content.contains("start.sh"));
    assert!(!ext.content.contains("guard.sh"));

    assert_eq!(
        support(&plan, "hooks.session-start"),
        Some(Support::Adapted)
    );
    assert_eq!(
        support(&plan, "hooks.pre-tool-use"),
        Some(Support::Unsupported)
    );
    assert_eq!(support(&plan, "plugins.extra"), Some(Support::Adapted));
}

// ------------------------------ generic -------------------------------------

#[test]
fn generic_dialect_reports_unsupported_gracefully() {
    let set = MechanismSet {
        hooks: vec![hook(HookEvent::Stop, "x.sh")],
        rules: vec![RuleDecl {
            name: "core".into(),
            content: "Text.".into(),
        }],
        skills: vec![SkillDecl {
            name: "s".into(),
            content: "c".into(),
        }],
        subagents: vec![SubagentDecl {
            name: "w".into(),
            instructions: "i".into(),
            ..Default::default()
        }],
        native_profile: Some("n".into()),
        ..Default::default()
    };
    let plan = Dialect::generic().adapt(&set);

    let rules = plan
        .artifacts
        .iter()
        .find(|a| a.path.ends_with("AGENTS.md"))
        .expect("generic rules");
    assert_eq!(rules.scope, ArtifactScope::Project);

    let skill = plan
        .artifacts
        .iter()
        .find(|a| a.path.ends_with(".agents/skills/s/SKILL.md"))
        .expect("generic skill");
    assert_eq!(skill.scope, ArtifactScope::UserHome);

    assert_eq!(support(&plan, "hooks.stop"), Some(Support::Unsupported));
    assert_eq!(support(&plan, "rules.core"), Some(Support::Native));
    assert_eq!(support(&plan, "skills.s"), Some(Support::Native));
    assert_eq!(support(&plan, "subagents.w"), Some(Support::Unsupported));
    assert_eq!(support(&plan, "native-profile"), Some(Support::Unsupported));
}

#[test]
fn adaptation_plan_serializes_for_foreign_hosts() {
    let set = MechanismSet {
        hooks: vec![hook(HookEvent::SessionStart, "x.sh")],
        ..Default::default()
    };
    let plan = a4aa::adapt(a4aa_codex::dialect(), &set);
    let value = serde_json::to_value(&plan).unwrap();
    assert_eq!(value["dialect"], "codex");
    assert!(value["artifacts"].is_array());
    assert_eq!(value["report"][0]["support"], "native");
}

// The generated-observer renderer is owned by `a4aa::hooks`, but the
// security half of the hook contract is the dialect-facing meaning these
// tests assert: veto-capable intents are never emitted, and a failing
// observer fails open instead of impersonating Enforce.

#[test]
fn generated_observers_never_claim_enforcement_or_injection() {
    for dialect in [
        a4aa_dialects::dialect("kilocode").unwrap(),
        a4aa_opencode::dialect(),
        a4aa_pi::dialect(),
    ] {
        for intent in [HookIntent::Enforce, HookIntent::Inject, HookIntent::Rewrite] {
            let plan = dialect.adapt(&MechanismSet {
                hooks: vec![
                    HookDecl {
                        intent,
                        ..hook(HookEvent::SessionStart, "guard.sh")
                    },
                    HookDecl {
                        intent,
                        ..hook(HookEvent::PreToolUse, "guard.sh")
                    },
                ],
                ..Default::default()
            });
            assert!(plan.artifacts.is_empty(), "{}", dialect.id);
            assert!(plan
                .report
                .iter()
                .all(|entry| entry.support == Support::Unsupported));
        }
    }
}

#[test]
fn generated_observers_report_failures_to_the_host_log_without_vetoing() {
    for (dialect, native_event) in [
        (a4aa_pi::dialect(), "session_start"),
        (a4aa_opencode::dialect(), "session.created"),
        (
            a4aa_dialects::dialect("kilocode").unwrap(),
            "session.created",
        ),
    ] {
        let set = MechanismSet {
            hooks: vec![HookDecl {
                intent: HookIntent::Notify,
                ..hook(HookEvent::SessionStart, "exit 7")
            }],
            ..Default::default()
        };
        let plan = dialect.adapt(&set);
        // Observer admission stays non-veto: the hook is emitted, not refused.
        assert_eq!(
            support(&plan, "hooks.session-start"),
            Some(Support::Adapted),
            "{}",
            dialect.id
        );
        let artifact = plan
            .artifacts
            .iter()
            .find(|a| a.content.contains("exit 7"))
            .expect("observer artifact");
        let module = serde_json::to_string(&artifact.content).unwrap();
        let invoke = if dialect.id == "pi" {
            "let cb; mod.default({on(name, handler) { if(name==='session_start') cb=handler }}); await cb({})"
        } else {
            "await (await mod.a4aaHooks()).event({event:{type:'session.created'}})"
        };
        let code=format!(
            "const mod=await import('data:text/javascript;base64,'+Buffer.from({module}).toString('base64'));console.error=(message,detail)=>console.log(JSON.stringify({{message,...detail}})); {invoke};"
        );
        let output = std::process::Command::new("node")
            .args(["--input-type=module", "-e", &code])
            .output()
            .expect("Node runs the generated observer");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let diagnostic: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(diagnostic["message"], "[a4aa] observer hook failed");
        assert_eq!(diagnostic["event"], native_event);
        assert_eq!(diagnostic["command"], "exit 7");
        assert_eq!(diagnostic["reason"], "exit 7");
    }
}

#[test]
fn native_hook_plan_projects_into_the_mixed_adaptation_plan() {
    let set = MechanismSet {
        hooks: vec![
            hook(HookEvent::SessionStart, "start.sh"),
            hook(HookEvent::SessionEnd, "unsupported.sh"),
        ],
        rules: vec![RuleDecl {
            name: "core".into(),
            content: "Rules text.".into(),
        }],
        ..Default::default()
    };
    let installation = a4aa::hooks::adapt(&a4aa::hooks::harnesses::CODEX.surface, &set.hooks);
    let plan = a4aa_codex::adapt(&set);
    for artifact in &installation.artifacts {
        let projected = plan
            .artifacts
            .iter()
            .find(|a| a.path == artifact.path)
            .expect("install artifact projected into the mixed plan");
        assert_eq!(projected.scope, ArtifactScope::UserHome);
        assert_eq!(projected.content, artifact.content);
        let mode = match &artifact.mode {
            a4aa::hooks::WriteMode::Create => WriteMode::Create,
            a4aa::hooks::WriteMode::JsonMerge { at } => WriteMode::JsonMerge { at: at.clone() },
        };
        assert_eq!(projected.mode, mode);
    }
    for entry in &installation.report {
        let support = match entry.support {
            a4aa::hooks::Support::Native => Support::Native,
            a4aa::hooks::Support::Adapted => Support::Adapted,
            a4aa::hooks::Support::Unsupported => Support::Unsupported,
        };
        let projected = plan
            .report
            .iter()
            .find(|e| e.item == entry.item)
            .expect("install verdict projected into the mixed plan");
        assert_eq!(projected.support, support);
        assert_eq!(projected.note.as_deref(), entry.note.as_deref());
    }
    // Non-hook emitters still contribute their artifacts and report items.
    assert!(plan.artifacts.iter().any(|a| a.path.ends_with("AGENTS.md")));
    assert_eq!(support(&plan, "rules.core"), Some(Support::Native));
}

#[test]
fn explicit_subagent_sandbox_requires_an_enforceable_native_knob() {
    let subagent = |sandbox: Option<&str>| SubagentDecl {
        name: "reviewer".into(),
        description: None,
        model: None,
        effort: None,
        sandbox: sandbox.map(str::to_owned),
        instructions: "Review.".into(),
    };
    // Codex's native agent config enforces `sandbox_mode` — the constraint
    // is emitted and the verdict stays Native.
    let plan = a4aa_codex::adapt(&MechanismSet {
        subagents: vec![subagent(Some("read-only"))],
        ..Default::default()
    });
    let artifact = plan
        .artifacts
        .iter()
        .find(|a| a.content.contains("reviewer"))
        .expect("codex subagent artifact");
    assert!(artifact.content.contains("sandbox_mode = \"read-only\""));
    assert_eq!(support(&plan, "subagents.reviewer"), Some(Support::Native));

    // Formats without an enforced knob (frontmatter markdown, Kiro JSON)
    // fail closed on an explicit sandbox request: Unsupported verdict and
    // no installable artifact that merely looks constrained.
    for dialect in [
        a4aa_claude::dialect(),
        a4aa_dialects::dialect("kiro").unwrap(),
    ] {
        let plan = dialect.adapt(&MechanismSet {
            subagents: vec![subagent(Some("read-only"))],
            ..Default::default()
        });
        assert_eq!(
            support(&plan, "subagents.reviewer"),
            Some(Support::Unsupported),
            "{}",
            dialect.id
        );
        assert!(
            !plan
                .artifacts
                .iter()
                .any(|a| a.content.contains("reviewer")),
            "an unconstrained subagent was emitted for {}: {:?}",
            dialect.id,
            plan.artifacts
        );
        assert!(
            plan.artifacts
                .iter()
                .all(|a| !a.content.contains("sandbox")),
            "{}",
            dialect.id
        );
        // An unspecified sandbox keeps the old verdict and artifact.
        let plan = dialect.adapt(&MechanismSet {
            subagents: vec![subagent(None)],
            ..Default::default()
        });
        assert_eq!(
            support(&plan, "subagents.reviewer"),
            Some(Support::Native),
            "{}",
            dialect.id
        );
        assert!(plan
            .artifacts
            .iter()
            .any(|a| a.content.contains("reviewer")));
    }
}
