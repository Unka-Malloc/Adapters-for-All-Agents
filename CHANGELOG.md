# Changelog

## Unreleased

Breaking relative to the published dependency surface: A4AA internalizes
the raw hook, context-store and statistics vocabulary that earlier lines
borrowed from sibling agent-platform crates. `ahe`, `acop`,
`acop-usage-core` and `token-usage-detector` are no longer dependencies or
re-exported upper layers.

- `a4aa::hooks` now owns the semantic hook declaration types, hook-store
  descriptors and deterministic artifact lowering used by `Dialect::adapt`.
  It also defines `RawHookSurface`: config location, native event table,
  native status and response-packet shape. Each retained `a4aa-<agent>`
  crate publishes its own `HOOKS`/`hooks()` surface; the hook engine's
  harness table remains inside A4AA rather than an upper-layer dependency.
- `a4aa::context` now owns raw context-store location and read primitives:
  host-token expansion, root location, deterministic file enumeration,
  JSONL decoding and text reads. Each adapter exposes `CONTEXT`/`context()`
  projected from its card's history roots.
- `a4aa::stats` now owns token-counter shapes, vendor-alias extraction,
  transcript/live/hosted usage declarations and the SQLite usage read
  interface: schema declarations, read-only schema/data query plans and
  strict record decoding. Transcript declarations distinguish cache-read
  hits from cache-write/cache-creation counters and preserve an explicitly
  reported total. Each adapter exposes
  `STATISTICS`/`statistics()` for one-way analytics consumers; A4AA itself
  has no dependency on analytics crates.
- `a4aa-dialects` gains optional name lookup for the raw `context`,
  `hooks` and `statistics` surfaces alongside its existing dialect, card
  and native-table registry.
- Every retained adapter crate carries raw-surface contract tests tying
  the three surfaces back to its card, validating structural hook metadata
  and validating statistics references against the declared context roots.
- The workspace verification gate now rejects a reintroduced normal-edge
  dependency on `ahe`, `acop`, Metera, Orditela or their usage-detector
  crates, keeping the one-way base/consumer direction executable rather
  than documented only.

## 0.5.2 — 2026-11-16

Core-only patch: `a4aa` is 0.5.2. The adapter family keeps its published
0.5.0 versions, except `a4aa-command-code` and `a4aa-dialects`, which move
to 0.5.1 for their source fixes; every adapter manifest accepts this core
through its `^0.5.0` requirement, so no coordinated 0.5.2 adapter release
is required.

- Add the structured refusal taxonomy: `FailureClass`
  (`quota_exhausted`, `rate_limited`, `model_overloaded`, `auth_expired`),
  `AdapterError.failure_class` / `retry_after_ms`, and the lane-neutral
  `classify_refusal` / `refusal_failure` helpers. CLI, ACP, RPC and serve
  refusal paths attach the class, and `a4aa serve` error `data` gains
  optional `failureClass` and `retryAfterMs` alongside `code`, `stage`,
  `retryable` and `uncertainEffect`.
- Correct the sidecar framing contract: `docs/sidecar-protocol.md` now
  states the real 1 MiB host→sidecar ingress cap and that an oversized or
  malformed ingress line is terminal (peer closed, pending calls fail,
  sessions closed through EOF cleanup, sidecar exits). The duplicated
  64 MiB/recovery claim is removed from the sidecar skill.
- Keep the serve child's stdout drained after startup discovery, so a
  server that keeps logging to stdout cannot receive EPIPE or block on a
  full pipe mid-session.
- Refuse a malformed serve-lane MCP server declaration before spawn with
  `agent_mcp_server_invalid`; a nameless entry or an empty command is
  never silently dropped or turned into an empty command.
- Scope serve cancellation to the turn generation that a successful
  interrupt targeted, and serialize prompts per session so a late quota,
  auth or transport failure keeps its real class and each turn receives
  only its own message feed.
- Point the Command Code card at the final `{"type":"result",…}` record's
  `finalText` reply instead of falling back to accumulated raw NDJSON.
- Make the published test sources self-contained: root fixtures live under
  `tests/fixtures/`, path dev-dependencies carry versions so packaging
  keeps them, the native-table doc consistency test moved out of the
  `a4aa-dialects` package, and cross-crate integration tests that need a
  sibling adapter stay in the workspace instead of shipping two
  incompatible `a4aa` types in one packaged test target. CI now builds the
  tests of the unpacked `a4aa` and `a4aa-dialects` packages.
- Resolve `ahe`, `acop` and `token-usage-detector` from crates.io instead
  of sibling checkouts; a fresh clone builds and verifies on its own.

## 0.5.0

Published 2026-11-07. Breaking relative to the published 0.4.x line: hook
installation and usage detection moved to their owning crates, the
conversation-context dependency is renamed `acop`, `TranscriptUsage` gains a required `temporality`
field, and `LaneSpec::Acp`, `AgentSpec` and `FeatureSurface` gain fields
— the whole a4aa-* family moves to 0.5.0 in lockstep; update dependent
crates together.

- Move hook installation ownership to AHE: `HookDecl`, `HookEvent`,
  `HookIntent`, `HookSurface`, `ExtensionKind` and the install-plan types
  (`InstallationPlan`, `Artifact`, `WriteMode`, `Support`) now come from
  `ahe::install`, re-exported as `a4aa::hooks`; each dialect's hook store
  resolves through `a4aa::hooks::harnesses`. `HookEvent::kebab_name`
  moved with the type, and the unused `a4aa::dialect::Event` alias is
  removed — `HookEvent` stays reachable as `a4aa::HookEvent` and
  `a4aa::hooks::HookEvent`.
- Route usage detection through Metera: `a4aa::TokenUsage` re-exports
  `token_usage_detector::TokenUsage`, and the vendor-alias and OpenCode
  usage shapes are extracted by `token_usage_detector::agent`
  (`from_aliases`, `from_opencode_tokens`).
- Rename the context dependency to ACOP: `a4aa::context` re-exports the
  `acop` crate (repository `Unka-Malloc/Agent-Context-Operators`), and
  the card types — `HistoryRoot`, `StoreKind`, `TranscriptUsage`,
  `UsageTemporality`, `SqliteUsageSpec` — re-export through `a4aa::card`.
- `TranscriptUsage` gains `temporality: UsageTemporality`: each card
  declares whether its persisted counters are per-record `Delta`s (all
  current cards) or `Cumulative` totals. Struct literals in dependent
  crates need the new field.
- Tighten the codex transcript-usage discriminator to
  `("type", "token_usage_record")`: `("payload.type", "token_count")`
  also matched `event_msg` mirror records and could count one turn's
  counters twice; the rollout's canonical usage envelope is the
  top-level `token_usage_record` record.
- Remove the generated release train from the tree (`.github` workflows,
  `release.py`, `release.lock`): freshness gates are enforced by
  maintainer-side release tooling outside this checkout. A single
  `.github/workflows/publish.yml` publishes one crate per pushed
  `<crate>-v<version>` tag through crates.io Trusted Publishing.
- Add `discovery` (allowlisted machine scan), `hostenv` (login-shell
  environment), `runtime` (host-neutral runtime ports),
  `protocol_selector` (evidence-pinned lane selection) and an SSH
  transport.
- Add `seatbelted_permission` to `AgentSpec` and the card's
  `FeatureSurface`: the preset whose confinement is "inherit the ambient
  sandbox". When the host already runs inside an OS sandbox that refuses
  a nested apply, any other requested preset is refused with
  `agent_permission_unenforceable` instead of being widened; the host
  requests the declared preset explicitly to run under the ambient
  sandbox only.
- Add `a4aa::route`: resolve a provider's model route (catalog, endpoint,
  credential) from the installed supplier configuration, and probe its
  reachability. An endpoint comes only from declarations bound to the
  provider (its own profile patch, catalog, plugin or the adapter package
  that plugin imports); the probe attaches a credential only over `https`
  or loopback `http`, follows no redirects, and `Debug` redacts
  credentials.
- Drop foreign `*_EXT_HOST_PID` bindings from verbatim environment
  inheritance, so an unrelated editor extension-host restart no longer
  terminates custody-spawned agents.
- `a4aa-hermes` declares the Hermes profile store's SQLite usage surface
  (`stored_usage()`), separate from transcript records.
- Restore `a4aa-copilot`, published at 0.4.1 but missing from this line:
  the GitHub Copilot card (ACP primary `copilot --acp --stdio
  --no-auto-update`, CLI `-p` JSONL alternate), its dialect and native
  table rejoin the 0.5.0 family and `a4aa-dialects`. The hook store now
  resolves through AHE's copilot harness and stays declared unadapted.
- Add `skills/sdk` and `skills/sidecar`: agent-facing guidance for the
  embedded-crate and `a4aa serve` integration modes.
- Add `enforced_permission` to `LaneSpec::Acp` (and `AcpLane`): a
  permission preset the spec's own configuration already enforces — a
  patch or injected config that locks the agent's mutation surface —
  satisfies an identical session request when the agent advertises no
  `permissions` selector; any other preset still fails closed.
- Extend the `dsh` card's detection surface to the Electron desktop
  distribution: `DeepSeek Harness.app` bundles a working `dsh` CLI at
  `Contents/Resources/runtime/cli/bin` (an Electron-as-Node shim over the
  same `~/.dsh` home and lanes), detected via `binary_dirs`/`apps`; the
  desktop's GUI-level settings marker joins `config`, and `processes` now
  matches the bundled shim's `DeepSeek Harness` image name.
- Fix the serve lane's served-turn detection: an assistant envelope that the
  server creates before a provider refusal (empty or marker-only content,
  no token usage) is no longer mistaken for billable output. Typed quota
  refusals therefore stay retryable and certain as documented, so custody
  fails over to the next candidate instead of parking the host's work on a
  capacity refusal.

## 0.4.1

Published 2026-10-25. Carries a source-breaking change as a patch:
`RpcSurface` gains stream-failure capture fields, so a 0.4.0 adapter
constructing the struct literally no longer compiles against a4aa 0.4.1 —
the whole a4aa-* family shipped in lockstep. Update dependent crates
together.

- Surface stream-reported turn failures on RPC lanes.
- Order dsh's SDK RPC lane primary over the ACP alternate.
- Tighten the ACP and RPC lanes' served evidence to output-bearing
  signals only.
- Classify admission-time quota refusals as certain non-effects so
  custody can replay the request on the next candidate.

## 0.4.0

Published 2026-10-24. A breaking update from 0.3.x: lane specs carry
required `mcp_servers`/`mcp_config` fields — update dependent crates
together.

- Deliver host MCP servers natively: rpc and acp lanes install declared
  servers, serve passes them at `session/new`, and the cli lane refuses a
  non-empty list instead of running without the tools.
- Install codex app-server MCP servers through `-c mcp_servers.*` with
  tool pre-approval limited to hosts' `toolsApprovalServers`.
- Add the `a4aa-dsh mount` binary provisioning the Command Code route —
  canonical endpoint plus an opt-in custom endpoint; private and
  IPv4-mapped hosts are refused, and HTTPS backslashes count as
  separators.
- Surface opencode's synthetic quota refusals as quota outcomes.
- Harden the trust boundary: card specs materialize a sanitized
  environment by default with host-environment fidelity behind explicit
  opt-in, the serve password is redacted from every observed line,
  artifact paths escaping their declared scope are refused, sidecar
  ingress is bounded separately, the read-only session boundary is proven
  before the server exists, and the ambient-auth fallback and mutable
  release-mode channel are closed.
- Let an instantly-exiting CLI agent's own exit stand.
- Regenerate the release train: the verify train runs in `verify.yml`,
  `publish.yml` keeps the OIDC job rebuilding artifacts inside the
  workflow, and the publish gate binds to real release tags under a
  provenance lock.

## 0.3.0

A breaking update from 0.2.x: the lane rework adds required fields to
constructible lane/surface types, and `command_code_patch` takes the
gateway base URL as a parameter. Update dependent crates together.

- Rework the acp/rpc/cli lane surfaces for lane independence, add the
  `max_frame_bytes` session bound, and tighten the sidecar session
  contract; permission/request now reports the host-facing session id,
  with the agent-native id retained under `raw`.
- Add per-agent `NATIVE` capability tables aggregated by
  `a4aa_dialects::natives()` into `docs/native-capability.md`; table
  freshness is enforced as a release gate by the generated release train
  (`.github/release-train.py`, weekly train / manual / tag-push paths).
- Mandate environment fidelity: specs declare how values resolve from
  the user's real environment; agents are never launched empty.
- Surface quota, usage-limit and capacity refusals as retryable, certain
  `agent_quota_exhausted` on all lanes so custody can fail over to the
  next candidate; the refusal classification is shared from `error.rs`,
  and unclassified failures keep the `error` stop reason.
- Restrict `InheritAll` over the sidecar wire to launches declaring
  `--trust-host-env`; untrusted callers are confined to the inert
  allowlist plus resolved literals, per the Environment Fidelity
  contract's custody boundary.
- Bound NDJSON frames at 1 MiB per lane by default with per-spec
  `max_frame_bytes` opt-in (pi declares 64 MiB); the sidecar↔host link
  carries its own documented 64 MiB bound.
- Make `command_code_patch` take the gateway `base_url` explicitly and
  require `https://`.
- Fix `StderrTail` truncation to cut on UTF-8 boundaries so a long
  multibyte stderr stream cannot panic and poison the tail lock.

## 0.2.1

Documentation and release-plumbing release; no behavior changes.

- Add `docs/design-direction.md` stating A4AA's native-max design
  direction: host capabilities are translated into a shared language, and
  declared capability gaps are reported, never silently dropped.
- Make the tag-triggered publish workflow treat an already-uploaded crate
  as a successful skip instead of a retry failure.

## 0.2.0

This release expands the public runtime descriptors and session configuration.
It is a breaking update from 0.1.x; update the core and adapter crates together.

- Add agent cards describing discovery, protocol entry points, supported
  selectors, usage reporting, and history locations as data.
- Add explicit session model, reasoning effort, mode, and permission selectors.
  Unsupported selectors fail before a turn begins.
- Extend ACP configuration negotiation, RPC session and completion handling,
  and CLI session binding, resume, cancellation, structured output, and usage.
- Preserve RPC notification order and report transport closure to pending turns.
- Keep completion notifications and streamed text reliable across bursts that
  arrive before a prompt acknowledgement.
- Honor explicit CLI cancellation during prompt writes and after output EOF.
- Preserve ACP cancellation during configuration and bound delivered ACP output
  without blocking permission or completion handling. Report resume-only support.
- Bound retained structured CLI output, drain oversized records, and continue
  reading session bindings and usage after the output budget is exhausted.
- Apply RPC output budgets at notification ingress, before slow host callbacks
  can accumulate payloads. Preserve response/permission progress and event order.
- Require valid acknowledgement IDs for correlated completion; preserve explicit
  cancellation before acknowledgements and during per-turn configuration.
- Reject unsupported resume requests at open, before spawning or reporting a binding.
- Keep Claude permission bypass opt-in. Generated extension observers support
  Notify hooks only; enforcement, injection and rewriting report Unsupported.
- Retain failed receipt evidence with its location in the typed error.
- Pump CLI input and output concurrently with bounded terminal read queues.
- Expand templates once without interpreting placeholder-like user data.
- Preserve session instructions in RPC prompt and configuration templates.
- Keep dispatched RPC turns owned by the session driver when a caller drops
  its waiting future; serialize request admission with explicit cancellation.
- Clean up descendants before reaping exited process-group leaders. On macOS,
  distinguish groups already in exit from real signal permission failures.
- Preserve required empty prompt arguments and JSON fields; omit only optional
  selectors that were not provided.
- Interpret removable CLI flags from literal templates, never expanded user text.
- Close active sessions through shared handles, including sidecar close and EOF,
  and reject new work once closing starts. Preserve cleanup failures without
  acknowledging a successful close.
- Propagate required RPC initialized-notification failures at the handshake stage.
- Resume Codex sessions without replaying historical turn payloads to the host.
  Fail pending RPC calls when a frame cannot be decoded instead of waiting for
  a response that was discarded.
- Derive card-generated CLI usage paths from the card's live usage declaration.
- Protect flat RPC control fields from parameter overrides, and surface
  contradictory model acknowledgements and invalid session receipts.
- Expose the same runtime capabilities through the `a4aa` sidecar.
- Publish the matching adapter crates and `a4aa-dialects` registry at 0.2.0.

### Updating from 0.1.x

Update custom `SessionRequest` values with a `SessionConfig` (or use their
defaults). Construct CLI lane variants with `LaneSpec::Cli(Box::new(...))`.
Custom lane descriptors must account for the new configuration and lifecycle
fields; use defaults for optional behavior. Direct `RpcLane` and `AcpLane`
construction now supplies `max_output_bytes` (`None` keeps unbounded output).
Card `CliSurface` no longer repeats `usage_path`; declare it once in
`UsageSurface.live.path`. Custom `CliLaneSpec` still carries its own usage path.
Match the new `AgentEvent::Usage`
variant when handling events exhaustively. RPC cancellation is asynchronous.
Existing 0.1.x registry packages remain available for consumers that have not
updated their source yet.

The 0.2.0 workspace and registry no longer include the following adapters:
`augment`, `codebuddy`, `craftagent`, `gemini`, `iflow`, `lingma`, `qoder`,
`qwen`, `roocode`, `trae`, and `windsurf`. Crate names use the `a4aa-`
prefix; the compound names are `a4aa-code-buddy`, `a4aa-craft-agent`, and
`a4aa-roo-code`. Hosts that still require these descriptors should retain the
applicable published 0.1.x adapter versions. Registry lookup in 0.2.0 returns
`None` for these identifiers; no replacement is selected automatically.
