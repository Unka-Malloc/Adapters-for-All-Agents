use a4aa::{
    artifact::*,
    hooks::{
        runtime::{Decision, Response, Support},
        HookEvent,
    },
};
use rusqlite::{Connection, OpenFlags};
use serde_json::json;
use std::path::Path;

#[test]
fn provider_ports_preserve_native_coverage_and_wire_shape() {
    let op = a4aa_dialects::hook_ops("claude-code").unwrap();
    assert_eq!(op.descriptor().id, "claude");
    assert_eq!(op.descriptor().inheritance, Support::Unknown);
    assert_eq!(op.native_key(HookEvent::PreCompaction), Some("PreCompact"));
    let msg = json!({"toolName":"Read","toolInput":{"path":"p"},"other":true});
    let normalized = op.normalize(HookEvent::PreToolUse, &msg).unwrap();
    assert_eq!(normalized["tool_name"], "Read");
    assert_eq!(normalized["tool_input"]["path"], "p");
    assert_eq!(normalized["other"], true);
    assert!(op
        .normalize(
            HookEvent::PreToolUse,
            &json!({"tool_name":"Write","toolName":"Read"})
        )
        .is_err());
    assert!(op
        .normalize(
            HookEvent::Stop,
            &json!({"hook_event_name":"Stop","hookEventName":"PreToolUse"})
        )
        .is_err());
    let deny = op
        .encode(
            HookEvent::PermissionRequest.into(),
            &Response {
                decision: Decision::Block,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(op.denies(HookEvent::PermissionRequest, &deny));
    assert!(a4aa_factory::hook_ops().capabilities().is_none());
    assert!(a4aa_dialects::hook_ops("unknown").is_none());
    for (name, card) in a4aa_dialects::cards() {
        let hooks = a4aa_dialects::hook_ops(name).unwrap();
        assert_eq!(
            a4aa_dialects::artifact_ops(name).unwrap().card().id,
            card.id
        );
        for event in HookEvent::ALL {
            assert_eq!(
                hooks.native_key(*event),
                a4aa::hooks::native_key(&card.dialect.hooks, *event)
            );
        }
    }
}

fn read(
    agent: &str,
    session: &str,
    name: &str,
    source: &str,
    bounds: ReadBounds,
) -> Result<ArtifactPage, ArtifactError> {
    let mut bytes = source.as_bytes();
    a4aa_dialects::artifact_ops(agent).unwrap().read(
        session,
        ArtifactSource::Transcript {
            reader: &mut bytes,
            size: source.len() as u64,
            relative: Path::new(name),
        },
        bounds,
    )
}

#[test]
fn bounded_artifacts_distinguish_session_edges_from_message_links() {
    let data = concat!(
        r#"{"type":"session_meta","payload":{"id":"s","source":{"subagent":{"thread_spawn":{"parent_thread_id":"root"}}}}}"#,
        "\n",
        r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}]}}"#,
        "\n",
        r#"{"type":"token_usage_record","payload":{"info":{"last_token_usage":{"input_tokens":4,"output_tokens":7}}}}"#
    );
    let b = ReadBounds {
        max_bytes: data.len(),
        max_records: 3,
        ..Default::default()
    };
    let page = read("codex", "s", "s.jsonl", data, b).unwrap();
    assert_eq!(page.parent.unwrap().parent, "root");
    assert_eq!(page.records[0].body, "done");
    assert_eq!(page.usage[0].input, Some(4));
    for bounds in [
        ReadBounds {
            max_bytes: data.len() - 1,
            ..b
        },
        ReadBounds {
            max_row_bytes: 20,
            ..b
        },
        ReadBounds {
            max_records: 2,
            ..b
        },
    ] {
        assert_eq!(
            read("codex", "s", "s.jsonl", data, bounds).err(),
            Some(ArtifactError::Budget)
        );
    }
    assert_eq!(
        read("codex", "x", "s.jsonl", data, b).err(),
        Some(ArtifactError::Identity)
    );
    let claude = r#"{"type":"assistant","sessionId":"root","parentUuid":"message","message":{"role":"assistant","content":[{"type":"thinking","thinking":"hidden"},{"type":"text","text":"done"}],"usage":{"input_tokens":3,"cache_read_input_tokens":2,"cache_creation_input_tokens":5,"output_tokens":7}}}"#;
    let p = read(
        "claude",
        "agent-a",
        "root/subagents/workflows/w/agent-a.jsonl",
        claude,
        b,
    )
    .unwrap();
    assert_eq!(
        p.parent.unwrap().evidence,
        EdgeEvidence::DelegatedTranscript
    );
    assert_eq!(p.records.len(), 1);
    assert_eq!(p.usage[0].input, Some(3));
    assert_eq!(p.usage[0].cache_read, Some(2));
    assert_eq!(p.usage[0].cache_write, Some(5));
    assert_eq!(p.usage[0].output, Some(7));
    let factory = concat!(
        r#"{"type":"session_start","id":"s"}"#,
        "\n",
        r#"{"type":"message","parentId":"a","message":{"visibility":"hidden","role":"user","content":"hidden"}}"#
    );
    let p = read("factory", "s", "s.jsonl", factory, b).unwrap();
    assert!(p.parent.is_none() && p.records.is_empty());
}

#[test]
fn database_ports_read_only_the_selected_branch_within_limits() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("store.sqlite");
    let mut writer = Connection::open(&path).unwrap();
    writer.execute_batch(r#"
    CREATE TABLE sessions(id,main_chain_id,hidden);
    INSERT INTO sessions VALUES('s',1,0),('hidden',1,1);
    CREATE TABLE message_nodes(session_id,node_id,parent_node_id,chat_message);
    INSERT INTO message_nodes VALUES('s',1,NULL,'{"role":"assistant","content":"visible"}'),('s',2,NULL,'{}');
    CREATE TABLE session(id,parent_id);
    INSERT INTO session VALUES('s','root');
    CREATE TABLE message(id,session_id,data,time_created);
    CREATE TABLE part(id,session_id,message_id,data,time_created);
    INSERT INTO message VALUES('m','s','{"role":"assistant"}',1);
    INSERT INTO part VALUES('p','s','m','{"type":"text","text":"visible"}',1);
    "#).unwrap();
    let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    for name in ["devin", "opencode"] {
        let op = a4aa_dialects::artifact_ops(name).unwrap();
        let b = ReadBounds::default();
        assert!(op
            .read("s", ArtifactSource::Database(&mut writer), b)
            .is_err());
        let p = op.read("s", ArtifactSource::Database(&mut db), b).unwrap();
        assert_eq!(p.parent.is_some(), name == "opencode");
        assert_eq!(p.records.len(), 1);
        assert_eq!(p.records[0].body, "visible");
        assert!(op
            .read("hidden", ArtifactSource::Database(&mut db), b)
            .is_err());
        assert_eq!(
            op.read(
                "s",
                ArtifactSource::Database(&mut db),
                ReadBounds { max_bytes: 5, ..b }
            )
            .err(),
            Some(ArtifactError::Budget)
        );
    }
}

#[test]
fn permission_operator_projects_one_shot_evidence_and_encodes_fail_closed() {
    use sha2::{Digest, Sha256};

    let op = a4aa::permission::operator();
    let frame = |options: serde_json::Value| {
        json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "session/request_permission",
            "params": {
                "sessionId": "native-session",
                "toolCall": {
                    "toolCallId": "c",
                    "name": "run_command",
                    "kind": "execute",
                    "title": "private-argument",
                    "rawInput": {"token": "private-input-canary"},
                },
                "options": options,
            },
        })
    };
    let one_shot = frame(json!([
        {"optionId": "always", "kind": "allow_always"},
        {"optionId": "once", "kind": "allow_once"},
    ]));
    let request = op.project(&one_shot).unwrap();
    assert_eq!(request.request_id, json!(7));
    assert_eq!(request.session_id.as_deref(), Some("native-session"));
    assert_eq!(request.option_id.as_deref(), Some("once"));
    assert_eq!(request.requested_tools, vec!["run_command".to_owned()]);
    assert_eq!(
        request.display_summary,
        "Permission requested for run_command"
    );
    assert!(!request.display_summary.contains("private-argument"));
    assert_eq!(
        request.action_digest,
        <[u8; 32]>::from(Sha256::digest(serde_json::to_vec(&one_shot).unwrap()))
    );
    assert_eq!(a4aa::permission::project(&one_shot), Some(request.clone()));
    assert_eq!(a4aa::permission::project(&one_shot).unwrap(), request);
    let allowed = op.encode(&request, true);
    assert_eq!(allowed["id"], json!(7));
    assert_eq!(allowed["result"]["outcome"]["outcome"], "selected");
    assert_eq!(allowed["result"]["outcome"]["optionId"], "once");
    assert_eq!(
        a4aa::permission::encode(&request, false)["result"]["outcome"]["outcome"],
        "cancelled"
    );

    for options in [
        json!([{"optionId": "always", "kind": "allow_always"}]),
        json!([
            {"optionId": "same", "kind": "allow_once"},
            {"optionId": "same", "kind": "allow_always"},
        ]),
        json!([
            {"optionId": "a", "kind": "allow_once"},
            {"optionId": "b", "kind": "allow_once"},
        ]),
        json!([{"optionId": "  ", "kind": "allow_once"}]),
        json!([{"optionId": "x".repeat(257), "kind": "allow_once"}]),
        json!([{"optionId": "a\0b", "kind": "allow_once"}]),
    ] {
        let request = op.project(&frame(options)).unwrap();
        assert!(request.option_id.is_none());
        assert_eq!(
            op.encode(&request, true)["result"]["outcome"]["outcome"],
            "cancelled"
        );
    }
    for invalid in [
        json!({"id": null, "method": "session/request_permission"}),
        json!({"id": 1.5, "method": "session/request_permission"}),
        json!({"id": "", "method": "session/request_permission"}),
        json!({"id": 1, "result": {}}),
        json!({"id": 1, "method": "session/update"}),
    ] {
        assert!(op.project(&invalid).is_none());
    }
    let string_id = json!({"id": "req-1", "method": "session/request_permission"});
    assert_eq!(op.project(&string_id).unwrap().request_id, json!("req-1"));
}

#[test]
fn isolated_review_operator_requires_proven_tool_disable_and_fresh_launch_flags() {
    for value in [
        a4aa_dialects::review_ops("unknown").is_none(),
        a4aa_dialects::review_ops("generic").is_none(),
    ] {
        assert!(value);
    }
    let mut supported = 0;
    for (name, card) in a4aa_dialects::cards() {
        let op = a4aa_dialects::review_ops(name).unwrap();
        assert!(std::ptr::eq(op.card(), card));
        let capability = op.capability();
        let launch = op.launch();
        assert_eq!(capability.supported(), launch.is_some(), "{name}");
        assert_eq!(capability.tools_disabled, capability.supported(), "{name}");
        assert_eq!(capability.fresh_session, capability.supported(), "{name}");
        let Some(spec) = launch else {
            assert!(op.evidence().contains("no verified"), "{name}");
            continue;
        };
        supported += 1;
        assert_eq!(spec.id, card.id, "{name}");
        let a4aa::LaneSpec::Cli(cli) = spec.lane else {
            panic!("{name} review launch is not cli")
        };
        assert!(!cli.capabilities().session_resume, "{name}");
        assert!(cli.resume_args.is_empty(), "{name}");
        assert!(cli.resume_spawn_args.is_empty(), "{name}");
        assert!(cli.open_args.is_empty(), "{name}");
        assert!(cli.binding_file_env.is_none(), "{name}");
        assert!(!op.evidence().is_empty(), "{name}");
        assert!(
            !cli.args.iter().any(|arg| arg.contains("{sessionId}")),
            "{name}"
        );
    }
    assert_eq!(supported, 2);
    let claude = a4aa_dialects::review_ops("claude").unwrap();
    let a4aa::LaneSpec::Cli(cli) = claude.launch().unwrap().lane else {
        panic!("claude review launch is cli")
    };
    for flag in [
        "--tools",
        "--safe-mode",
        "--strict-mcp-config",
        "--no-session-persistence",
    ] {
        assert!(
            cli.args.iter().any(|arg| arg == flag),
            "claude missing {flag}"
        );
    }
    assert!(cli.args.iter().any(|arg| arg.is_empty()));
    let pi = a4aa_dialects::review_ops("pi").unwrap();
    let a4aa::LaneSpec::Cli(cli) = pi.launch().unwrap().lane else {
        panic!("pi review launch is cli")
    };
    for flag in ["--no-tools", "--no-extensions", "--no-mcp", "--no-session"] {
        assert!(cli.args.iter().any(|arg| arg == flag), "pi missing {flag}");
    }
    assert!(a4aa_dialects::review_ops("cursor")
        .unwrap()
        .launch()
        .is_none());
}
