//! The scripts, and the *shape* predicates that choose between their steps.
//!
//! Every decision in this module is a function of the request body alone. That is not a stylistic
//! preference: see the module docs on [`crate`] — Claude Code issues a session-title request
//! concurrently with the first real turn, so "which request is this" is a race, and the Python
//! ancestor of this provider (`spikes/s6/canned_provider.py`) got it wrong by counting turns.
//! Nothing here counts anything.

use serde_json::{Value, json};

use crate::{RequestKind, anthropic, classify_anthropic, gemini, openai, responses};

/// `call_id` of the child's `apply_patch` step. Its later echo in `input` is how the provider
/// recognises that the patch step has already happened.
pub const PATCH_CALL_ID: &str = "call_marion_patch_1";
/// `call_id` of the child's `report` step, used the same way.
pub const REPORT_CALL_ID: &str = "call_marion_report_1";
/// `call_id` of a child's [`EditTurn`] — the write it makes into its own worktree before it
/// reports. Distinct from [`PATCH_CALL_ID`], which is the Responses wire's own edit step: a run
/// carries one or the other, never both, and two ids that could collide across wires would be a
/// trap the day a test scripted both.
pub const EDIT_CALL_ID: &str = "call_marion_edit_1";
/// `tool_use.id` of the root's single tool call. The root's `tool_result` quotes it back, and — as
/// S9 records — so does the `can_use_tool` frame's `tool_use_id`, which is how a permission ask is
/// tied to the call that provoked it.
pub const ROOT_TOOL_USE_ID: &str = "toolu_marion_spawn_1";

/// `tool_use.id` of an **Anthropic** child's [`EditTurn`]. Distinct from [`ROOT_TOOL_USE_ID`] for
/// the reason [`ROOT_CALL_ID`] is distinct from [`REPORT_CALL_ID`]: in a same-harness cell the root
/// and the child speak one wire, and a shared id would make one node's transcript look like the
/// other's.
pub const EDIT_TOOL_USE_ID: &str = "toolu_marion_edit_1";

/// `call_id` of a **root's** single tool call on the two wires that use one (Responses, Chat
/// Completions). Distinct from [`REPORT_CALL_ID`] on purpose: in a same-harness run the root and
/// its child speak the same wire, and two nodes quoting one id back would make each other's
/// transcripts look finished.
pub const ROOT_CALL_ID: &str = "call_marion_root_1";

/// The packaged deterministic-provider scenario that drives a Codex root and Codex child through
/// one Responses endpoint.
pub const CODEX_ROOT_CODEX_CHILD_SCENARIO: &str = "codex-root-codex-child";
/// Present only in the root prompt for [`Scenario::CodexRootCodexChild`]. The root and child speak
/// the same wire, so request content—not arrival order—is the role authority.
pub const CODEX_ROOT_MARKER: &str = "MARION-CANNED-CODEX-ROOT-7ad1";

/// The packaged recursive scenario: Codex root → OpenCode child → Gemini grandchild.
pub const CODEX_ROOT_OPENCODE_CHILD_GEMINI_GRANDCHILD_SCENARIO: &str =
    "codex-root-opencode-child-gemini-grandchild";
/// Present in only the recursive scenario's Codex root task.
pub const CODEX_OPENCODE_GEMINI_ROOT_MARKER: &str = "MARION-CANNED-RECURSIVE-ROOT-31de";
/// Present in only the recursive scenario's OpenCode child task.
pub const CODEX_OPENCODE_GEMINI_CHILD_MARKER: &str = "MARION-CANNED-RECURSIVE-CHILD-31de";
/// Present in only the recursive scenario's Gemini grandchild task.
pub const CODEX_OPENCODE_GEMINI_GRANDCHILD_MARKER: &str = "MARION-CANNED-RECURSIVE-GRANDCHILD-31de";

/// The packaged Claude ACP scenario; its only scripted MCP call is `mcp__marion__report`.
pub const CODEX_ROOT_ACP_CLAUDE_CHILD_SCENARIO: &str = "codex-root-acp-claude-child";
/// Present in only the ACP Claude scenario's Codex root task.
pub const CODEX_ACP_CLAUDE_ROOT_MARKER: &str = "MARION-CANNED-ACP-CLAUDE-ROOT-7f41";
/// Present in only the ACP Claude child's task.
pub const CODEX_ACP_CLAUDE_CHILD_MARKER: &str = "MARION-CANNED-ACP-CLAUDE-CHILD-7f41";

/// Finite, supported conversations exposed by the packaged deterministic provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scenario {
    /// A Codex root calls `spawn` for the unchanged Codex child described by [`Script::default`].
    CodexRootCodexChild,
    /// A Codex root delegates to an OpenCode child, which delegates to a Gemini grandchild.
    CodexRootOpenCodeChildGeminiGrandchild,
    /// A Codex root delegates to isolated Claude ACP with no harness-native availability entries,
    /// the full Marion MCP catalog at runtime, and one scripted `mcp__marion__report` call.
    CodexRootAcpClaudeChild,
}

impl Scenario {
    pub const NAMES: [&'static str; 3] = [
        CODEX_ROOT_CODEX_CHILD_SCENARIO,
        CODEX_ROOT_OPENCODE_CHILD_GEMINI_GRANDCHILD_SCENARIO,
        CODEX_ROOT_ACP_CLAUDE_CHILD_SCENARIO,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::CodexRootCodexChild => CODEX_ROOT_CODEX_CHILD_SCENARIO,
            Self::CodexRootOpenCodeChildGeminiGrandchild => {
                CODEX_ROOT_OPENCODE_CHILD_GEMINI_GRANDCHILD_SCENARIO
            }
            Self::CodexRootAcpClaudeChild => CODEX_ROOT_ACP_CLAUDE_CHILD_SCENARIO,
        }
    }

    /// Compose existing root and child script types; no scenario owns a second response machine.
    pub fn script(self) -> Script {
        match self {
            Self::CodexRootCodexChild => {
                let mut script = Script::default();
                script.root = Some(RootScript {
                    marker: CODEX_ROOT_MARKER.into(),
                    turn: RootTurn {
                        tool: "spawn".into(),
                        args: script.root_tool_input.clone(),
                        final_text: script.root_final_text.clone(),
                    },
                });
                script
            }
            Self::CodexRootOpenCodeChildGeminiGrandchild => {
                Script {
                    nodes: vec![NodeScript {
                        marker: CODEX_OPENCODE_GEMINI_ROOT_MARKER.into(),
                        call_prefix: "call_recursive_root".into(),
                        turns: vec![ScriptedCall::new(
                            "spawn",
                            json!({
                                "agent_type": "opencode",
                                "prompt": format!(
                                    "{CODEX_OPENCODE_GEMINI_CHILD_MARKER}: write the recursive child marker, delegate {CODEX_OPENCODE_GEMINI_GRANDCHILD_MARKER}, then report back."
                                ),
                                "acceptance_criteria": [
                                    "src/marion_recursive_child.txt contains the recursive child marker",
                                    "the Gemini grandchild reports its own marker file",
                                ],
                                "writable_scope": ["src/**"],
                                "timeout_secs": 120,
                            }),
                        )],
                        final_text: "The OpenCode child and Gemini grandchild both reported. Recursive delegation complete."
                            .into(),
                    },
                    NodeScript {
                        marker: CODEX_OPENCODE_GEMINI_CHILD_MARKER.into(),
                        call_prefix: "call_recursive_opencode".into(),
                        turns: vec![
                            ScriptedCall::new(
                                "write",
                                json!({
                                    "filePath": "src/marion_recursive_child.txt",
                                    "content": "marion recursive: written by the canned opencode child\n",
                                }),
                            ),
                            ScriptedCall::new(
                                "marion_spawn",
                                json!({
                                    "agent_type": "gemini-impl",
                                    "prompt": format!(
                                        "{CODEX_OPENCODE_GEMINI_GRANDCHILD_MARKER}: write the recursive grandchild marker and report back."
                                    ),
                                    "acceptance_criteria": [
                                        "src/marion_recursive_grandchild.txt contains the recursive grandchild marker",
                                    ],
                                    "writable_scope": ["src/**"],
                                    "timeout_secs": 90,
                                }),
                            ),
                            ScriptedCall::new(
                                "marion_report",
                                json!({
                                    "narrative": "The OpenCode child wrote its marker and the Gemini grandchild reported successfully."
                                }),
                            ),
                        ],
                        final_text: "The Gemini grandchild returned and this OpenCode child reported. Done."
                            .into(),
                    }],
                    gemini_edit: Some(EditTurn {
                        tool: "write_file".into(),
                        args: json!({
                            "file_path": "src/marion_recursive_grandchild.txt",
                            "content": "marion recursive: written by the canned gemini grandchild\n",
                        }),
                    }),
                    gemini_report_args: json!({
                        "narrative": "The Gemini grandchild wrote its recursive marker and is reporting back."
                    }),
                    gemini_final_text: "Reported the recursive grandchild result through marion. Done."
                        .into(),
                    ..Script::default()
                }
            }
            Self::CodexRootAcpClaudeChild => Script {
                nodes: vec![
                    NodeScript {
                        marker: CODEX_ACP_CLAUDE_ROOT_MARKER.into(),
                        call_prefix: "call_acp_claude_root".into(),
                        turns: vec![ScriptedCall::new(
                            "spawn",
                            json!({
                                "agent_type": "acp-claude",
                                "prompt": format!(
                                    "{CODEX_ACP_CLAUDE_CHILD_MARKER}: report that the isolated Claude ACP child started successfully. Do not modify files."
                                ),
                                "acceptance_criteria": [
                                    "the isolated Claude ACP child reports successful startup through marion",
                                ],
                                "timeout_secs": 90,
                            }),
                        )],
                        final_text: "The isolated Claude ACP child reported successfully. Delegation complete."
                            .into(),
                    },
                    NodeScript {
                        marker: CODEX_ACP_CLAUDE_CHILD_MARKER.into(),
                        call_prefix: "toolu_acp_claude_child".into(),
                        turns: vec![ScriptedCall::new(
                            "mcp__marion__report",
                            json!({
                                "narrative": "The isolated Claude ACP child started and is reporting through marion."
                            }),
                        )],
                        final_text: "Reported successful isolated Claude ACP startup through marion. Done."
                            .into(),
                    },
                ],
                ..Script::default()
            },
        }
    }
}

impl std::str::FromStr for Scenario {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            CODEX_ROOT_CODEX_CHILD_SCENARIO => Ok(Self::CodexRootCodexChild),
            CODEX_ROOT_OPENCODE_CHILD_GEMINI_GRANDCHILD_SCENARIO => {
                Ok(Self::CodexRootOpenCodeChildGeminiGrandchild)
            }
            CODEX_ROOT_ACP_CLAUDE_CHILD_SCENARIO => Ok(Self::CodexRootAcpClaudeChild),
            _ => Err(format!(
                "unknown scenario {value:?}; expected one of: {}",
                Self::NAMES.join(", ")
            )),
        }
    }
}

/// Which wire format a request is speaking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wire {
    /// Anthropic Messages, spoken by the Claude Code root.
    Anthropic,
    /// OpenAI Responses, spoken by the `codex exec` child.
    Responses,
    /// Gemini `generateContent`, spoken by a `gemini` child.
    ///
    /// `streaming` distinguishes `:streamGenerateContent?alt=sse` from `:generateContent`. It is
    /// the one thing on this wire that genuinely *is* a property of the path — the body is
    /// byte-identical either way — and it selects a framing, never a script step. Carrying it here
    /// keeps [`Script::respond`] a function of `(wire, body)` as it already was.
    Gemini {
        /// `true` for the SSE endpoint, `false` for the plain-JSON one.
        streaming: bool,
    },
    /// OpenAI Chat Completions, spoken by an `opencode` child.
    OpenAi,
}

/// The name this wire is recorded under in the request log.
pub fn wire_name(wire: Wire) -> &'static str {
    match wire {
        Wire::Anthropic => "anthropic",
        Wire::Responses => "responses",
        Wire::Gemini { .. } => "gemini",
        Wire::OpenAi => "openai",
    }
}

/// Tell the four wires apart.
///
/// The body is the primary evidence and the path only a tiebreak: every harness lets the operator
/// choose the base URL, so a path is configuration, whereas the top-level request key is the
/// protocol. Three of the four announce themselves outright — `contents` is Gemini, `input` is
/// Responses, `messages` is one of the two Chat wires — and the fourth needs one more step.
///
/// **The `messages` collision is real and is resolved on measured shape, not on the path.** Both
/// Anthropic Messages and OpenAI Chat Completions carry a top-level `messages` array, so the key
/// alone is not a discriminator; see [`messages_wire`] for which shapes inside it are.
pub fn classify_wire(path: &str, body: &Value) -> Option<Wire> {
    if body.get("contents").and_then(Value::as_array).is_some() {
        return Some(Wire::Gemini {
            streaming: gemini_streaming(path),
        });
    }
    if body.get("input").is_some() {
        return Some(Wire::Responses);
    }
    if body.get("messages").and_then(Value::as_array).is_some() {
        return Some(messages_wire(path, body));
    }
    if path.contains(":streamGenerateContent") || path.contains(":generateContent") {
        return Some(Wire::Gemini {
            streaming: gemini_streaming(path),
        });
    }
    if path.contains("/chat/completions") {
        return Some(Wire::OpenAi);
    }
    if path.contains("/messages") {
        return Some(Wire::Anthropic);
    }
    if path.contains("/responses") {
        return Some(Wire::Responses);
    }
    None
}

/// SSE or plain JSON, from the endpoint the CLI chose.
///
/// `:streamGenerateContent` and `alt=sse` travel together in every S12 capture; either alone is
/// taken as streaming, because answering SSE with JSON hangs the client and the reverse is an
/// obvious parse error.
fn gemini_streaming(path: &str) -> bool {
    path.contains(":streamGenerateContent") || path.contains("alt=sse")
}

/// Split the two wires that both call their transcript `messages`.
///
/// Measured discriminators, strongest first — each is a *structural* difference, present on every
/// request the respective harness makes, not a substring anywhere in the body:
///
/// 1. **The tool declarations.** Anthropic declares `tools[].input_schema` at the top of each tool
///    object; OpenAI wraps every tool as `{"type":"function","function":{…}}`. S13 saw the
///    `tools[].function` form on the wire from opencode, and the s1 Anthropic fixtures carry
///    `input_schema`. Both harnesses declare marion's MCP tools on *every* turn, so this is stable
///    rather than edge-triggered — the same property [`classify_root`] depends on.
/// 2. **The transcript.** Anthropic represents a call and its result as content *blocks*
///    (`{"type":"tool_use"}` / `{"type":"tool_result"}`) inside a message; OpenAI puts
///    `tool_calls` on an assistant message and answers with a whole message of `role: "tool"`.
///    These shapes cannot both be valid in one body.
///
/// Only if a body offers neither — a bare `messages` array, which neither harness ever sends —
/// does the path break the tie, and then in exactly the way the rest of this function uses it: as
/// configuration, consulted last. The tie defaults to Anthropic, which is what this provider
/// answered before the two Chat wires had to share the key.
///
/// Deliberately *not* used as discriminators: `max_tokens` (Anthropic requires it, but OpenAI
/// permits it, so its presence proves nothing), and `stream: true` (both wires stream).
fn messages_wire(path: &str, body: &Value) -> Wire {
    for tool in body
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if tool.get("function").and_then(Value::as_object).is_some() {
            return Wire::OpenAi;
        }
        if tool.get("input_schema").is_some() {
            return Wire::Anthropic;
        }
    }
    for message in body
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if message
            .get("tool_calls")
            .and_then(Value::as_array)
            .is_some()
            || message.get("role").and_then(Value::as_str) == Some("tool")
        {
            return Wire::OpenAi;
        }
        let blocked = message
            .get("content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|b| b.get("type").and_then(Value::as_str))
            .any(|t| matches!(t, "tool_use" | "tool_result"));
        if blocked {
            return Wire::Anthropic;
        }
    }
    if path.contains("/chat/completions") {
        Wire::OpenAi
    } else {
        Wire::Anthropic
    }
}

/// Where the root is in its two-step script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootStep {
    /// Nothing has been delegated yet: call `spawn`.
    Delegate,
    /// The conversation already carries the result of that call: say something and stop.
    Finish,
}

/// Where the child is in its three-step script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildStep {
    /// No edit yet: emit the `exec`/`apply_patch` call.
    ApplyPatch,
    /// The patch is in the transcript: return through marion's `report`.
    Report,
    /// Both have happened: emit the final message.
    Finish,
}

/// Where a `gemini` child is in its two-step script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeminiStep {
    /// Nothing has come back yet: call marion's `report`.
    Report,
    /// The transcript already carries that call's `functionResponse`: say something and stop.
    Finish,
}

/// Where an `opencode` child is in its two-step script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenAiStep {
    /// Nothing has come back yet: call marion's `report`.
    Report,
    /// The transcript already carries that call: say something and stop.
    Finish,
}

/// What a Gemini request is asking for, decided by shape alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeminiKind {
    /// A real turn: carries a non-empty `tools` array.
    ScriptedTurn,
    /// The CLI's model-routing classifier call. Answered with a fixed stub.
    RouterProbe,
}

/// Classify a Gemini `generateContent` request.
///
/// Same rule and same reasoning as [`classify_anthropic`]: a request carrying no tools is not a
/// turn we have a script for, and treating it as one is the failure this function exists to
/// prevent. On this wire the no-tools request has a name and a measured cost. S12: with no explicit
/// `-m` the CLI first asks `gemini-3.1-flash-lite`, over **non-streaming `:generateContent`**, for
/// a structured routing verdict — and a canned reply it could not use made it retry five times and
/// then hang, with no error printed anywhere.
///
/// marion's adapter always passes an explicit `-m`, so in a marion run this arm should never fire.
/// It exists so that when it does fire — an operator running the CLI by hand, a future model alias
/// that re-enables routing — the answer is a well-formed terminal response and the client gives up
/// on routing rather than hanging. **The verdict payload is a guess**: S12 recorded that the
/// classifier expects "a structured routing verdict" but never captured its schema, which is why
/// [`Script::gemini_router_verdict`] is a field an adapter can retarget rather than a constant.
///
/// Note this shares its shape with the trap S12 records for `trust: true`: a gemini child whose MCP
/// server is untrusted has its tools stripped from the request body entirely, so it too would land
/// here. That is the correct outcome — there is no tool to script a call to.
pub fn classify_gemini(body: &Value) -> GeminiKind {
    let has_tools = body
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|t| !t.is_empty());
    if has_tools {
        GeminiKind::ScriptedTurn
    } else {
        GeminiKind::RouterProbe
    }
}

/// Decide the gemini child's step from the `contents` it sent us.
///
/// The signal is a `functionCall` or `functionResponse` **part** naming `report_tool`. Structured
/// evidence only, for the reason [`classify_child`] gives: the tool's name is also in the request's
/// `tools` declaration and in the system instruction on every single turn, so any substring scan
/// would answer `Finish` to turn one and the child would never call anything.
///
/// The name is a parameter rather than a constant because the model-facing spelling is the
/// harness's, not marion's ([`Script::gemini_report_tool`]).
pub fn classify_gemini_step(body: &Value, report_tool: &str) -> GeminiStep {
    let called = gemini_parts(body).any(|part| {
        ["functionCall", "functionResponse"].iter().any(|key| {
            part.get(key)
                .and_then(|c| c.get("name"))
                .and_then(Value::as_str)
                == Some(report_tool)
        })
    });
    if called {
        GeminiStep::Finish
    } else {
        GeminiStep::Report
    }
}

fn gemini_parts(body: &Value) -> impl Iterator<Item = &Value> {
    body.get("contents")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|content| content.get("parts").and_then(Value::as_array))
        .flatten()
}

/// Decide the opencode child's step from the `messages` it sent us.
///
/// The signal is an assistant message whose `tool_calls[].function.name` is `report_tool`, or the
/// `role: "tool"` message answering it. Chat Completions is stateless, so opencode replays the
/// whole transcript on every request and the evidence is stable once present — the same property
/// [`classify_root`] relies on, and the reason neither classifier needs to remember anything.
///
/// Structured evidence only, again: `report_tool` is named in `tools[]` on every turn.
pub fn classify_openai_step(body: &Value, report_tool: &str) -> OpenAiStep {
    let called = body
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|message| {
            let calls = message
                .get("tool_calls")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .any(|call| {
                    call.get("function")
                        .and_then(|f| f.get("name"))
                        .and_then(Value::as_str)
                        == Some(report_tool)
                });
            let answered = message.get("role").and_then(Value::as_str) == Some("tool")
                && message.get("name").and_then(Value::as_str) == Some(report_tool);
            calls || answered
        });
    if called {
        OpenAiStep::Finish
    } else {
        OpenAiStep::Report
    }
}

/// Decide the root's step from the conversation it sent us.
///
/// The signal is a `tool_result` block anywhere in `messages`. Claude Code replays the whole
/// conversation on every turn, so once `spawn` has returned, its result is present on this and
/// every later request — which makes the predicate stable rather than edge-triggered.
pub fn classify_root(body: &Value) -> RootStep {
    let has_result = body
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| m.get("content").and_then(Value::as_array))
        .flatten()
        .any(|block| block.get("type").and_then(Value::as_str) == Some("tool_result"));
    if has_result {
        RootStep::Finish
    } else {
        RootStep::Delegate
    }
}

/// Has this Anthropic transcript already carried a `tool_use` block naming `tool`?
///
/// The name-based counterpart to [`classify_root`], which asks only whether *any* `tool_result` has
/// come back. That coarser question is sufficient for a node with one call to make and wrong for a
/// node with two: a child that writes before it reports has a `tool_result` in hand the moment its
/// write returns, and [`classify_root`] would send it straight to its closing message with `report`
/// never called.
///
/// Structured evidence only, for the reason [`classify_child`] gives: `tool` is also named in the
/// request's `tools` declaration on every single turn, so a substring scan would answer "already
/// called" to turn one and nothing would ever be called at all.
///
/// # This function's only guard is a unit test, and that is a dated fact
///
/// **Measured, not supposed:** swap this predicate back for [`classify_root`] and
/// `an_unrelated_tool_result_does_not_advance_the_anthropic_edit_script` fails — while **every
/// end-to-end cell in `cross_product.rs` still passes**, claude children included.
///
/// The cells do not discriminate it because **no cell's script makes two built-in calls**: each
/// scripted claude child writes once and then reports, so the two predicates agree on every
/// transcript that actually occurs. The discriminating case — some *other* tool returning before the
/// report — is constructed deliberately in the unit test and nowhere else.
///
/// # The vocabulary has grown, and the debt this warning names is now live rather than hypothetical
///
/// This paragraph used to read *"the day that vocabulary grows past one word…"*. That day has come:
/// `claude-impl` declares `[read, write]` since `read` was measured on all four harnesses
/// (`tests/fixtures/s14/`), so a claude child is now offered `Read` **and** `Write`, and an
/// unrelated `tool_result` arriving before the report is an ordinary event for any real model.
///
/// Two things follow, and they are different.
///
/// - **The predicate is already the correct one**, and this function is what makes the two-call
///   shape work. Nothing is broken today, and no cell is wrong.
/// - **The end-to-end guard is still owed and is still not here.** [`Script::anthropic_edit`] holds
///   **one** `EditTurn`, so no cell in `cross_product.rs` can script a read *and* a write before its
///   report, and a swap back to [`classify_root`] would still leave all sixteen cells green while
///   ending a child's run on its own read: `report` never called, the contract `Unreported`,
///   `changed_paths` populated by the write that did happen. Paying it means a second scripted edit
///   on this wire and a cell that uses it — a change to the canned provider's script shape, which
///   is why it was not taken as a side effect of adding the verb. **Whoever touches this wire's
///   script next owes it.**
pub fn anthropic_called(body: &Value, tool: &str) -> bool {
    body.get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| m.get("content").and_then(Value::as_array))
        .flatten()
        .any(|block| {
            block.get("type").and_then(Value::as_str) == Some("tool_use")
                && block.get("name").and_then(Value::as_str) == Some(tool)
        })
}

/// Decide the child's step from the `input` array it sent us.
///
/// Only *call* and *call output* items count as evidence. A substring scan would be wrong: under
/// code mode codex ships its tool catalogue inside `input` as an `additional_tools` developer
/// message (S6), so the words `exec` and `report` appear on turn one already.
pub fn classify_child(body: &Value) -> ChildStep {
    let input: Vec<&Value> = body
        .get("input")
        .and_then(Value::as_array)
        .map(|a| a.iter().collect())
        .unwrap_or_default();
    if input
        .iter()
        .any(|it| is_echo_of(it, REPORT_CALL_ID) || is_report_call(it))
    {
        ChildStep::Finish
    } else if input
        .iter()
        .any(|it| is_echo_of(it, PATCH_CALL_ID) || is_custom_tool_item(it))
    {
        ChildStep::Report
    } else {
        ChildStep::ApplyPatch
    }
}

/// Our own `call_id`, quoted back to us on a later turn — the most precise possible evidence,
/// since this provider authored the id.
fn is_echo_of(item: &Value, call_id: &str) -> bool {
    item.get("call_id").and_then(Value::as_str) == Some(call_id)
}

fn item_type(item: &Value) -> &str {
    item.get("type").and_then(Value::as_str).unwrap_or("")
}

/// A call to one of marion's verbs under either spelling S6 found: the `{name, namespace}` form
/// codex dispatches on, or the `mcp_tool_call` item it surfaces the result as.
fn is_mcp_call(item: &Value, tool: &str) -> bool {
    match item_type(item) {
        "function_call" => item.get("name").and_then(Value::as_str) == Some(tool),
        "mcp_tool_call" => item.get("tool").and_then(Value::as_str) == Some(tool),
        _ => false,
    }
}

/// A call to marion's `report`, the verb M1's codex child returns through.
fn is_report_call(item: &Value) -> bool {
    is_mcp_call(item, "report")
}

/// Decide a **root**'s step on the Responses wire, from the `input` array it sent us.
///
/// Two steps, not the child's three: a root has nothing to patch — its cwd is the repository
/// itself, and a canned `apply_patch` there would edit the operator's own tree rather than a
/// worktree. Evidence is the same kind [`classify_child`] takes and for the same reason (the tool
/// catalogue names every verb on turn one, so a substring scan answers `Finish` to turn one): our
/// own [`ROOT_CALL_ID`] quoted back, or a call item naming `tool`.
pub fn classify_responses_root(body: &Value, tool: &str) -> RootStep {
    let called = body
        .get("input")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|it| is_echo_of(it, ROOT_CALL_ID) || is_mcp_call(it, tool));
    if called {
        RootStep::Finish
    } else {
        RootStep::Delegate
    }
}

fn is_custom_tool_item(item: &Value) -> bool {
    matches!(
        item_type(item),
        "custom_tool_call" | "custom_tool_call_output"
    )
}

/// A **root**'s canned behaviour on whichever wire its harness speaks: call one tool, then stop.
///
/// One type for all four wires rather than four sets of fields, because a root's script genuinely
/// is the same two-step machine everywhere — delegate, then say something once the result is in the
/// transcript. What differs is the *frame* each wire carries it in, and [`Script::respond`] already
/// knows the wire.
///
/// It exists because [`Script`]'s per-wire fields describe **one** node, and the cross-product
/// matrix runs two: in a same-harness cell (a codex root spawning a codex child) both nodes speak
/// one wire, so "which script is this request asking for" cannot be answered from the wire alone.
/// See [`RootScript::marker`] for how it *is* answered — by shape, never by arrival order.
#[derive(Debug, Clone)]
pub struct RootTurn {
    /// marion's verb in **this wire's** spelling, which the harnesses disagree about and nothing
    /// here translates between: `mcp__marion__spawn` on Anthropic, `mcp_marion_spawn` on Gemini,
    /// `marion_spawn` on Chat Completions, and the bare `spawn` on Responses (see
    /// [`crate::responses::mcp_call`] for why that one is bare).
    pub tool: String,
    /// Arguments for that call — for `spawn`, the child's agent type, prompt and scope.
    pub args: Value,
    /// The root's closing text turn, once the call's result is in its transcript.
    pub final_text: String,
}

impl RootTurn {
    fn respond(&self, wire: Wire, body: &Value) -> String {
        match wire {
            Wire::Anthropic => match classify_root(body) {
                RootStep::Delegate => {
                    anthropic::tool_use_turn(&self.tool, ROOT_TOOL_USE_ID, &self.args)
                }
                RootStep::Finish => anthropic::text_turn(&self.final_text),
            },
            Wire::Responses => match classify_responses_root(body, &self.tool) {
                RootStep::Delegate => responses::mcp_call(&self.tool, &self.args, ROOT_CALL_ID),
                RootStep::Finish => responses::final_message(&self.final_text),
            },
            Wire::Gemini { streaming } => match classify_gemini_step(body, &self.tool) {
                GeminiStep::Report => gemini::function_call_turn(&self.tool, &self.args, streaming),
                GeminiStep::Finish => gemini::text_turn(&self.final_text, streaming),
            },
            Wire::OpenAi => match classify_openai_step(body, &self.tool) {
                OpenAiStep::Report => openai::tool_call_turn(&self.tool, ROOT_CALL_ID, &self.args),
                OpenAiStep::Finish => openai::text_turn(&self.final_text),
            },
        }
    }
}

/// A child's **edit** turn: the write it makes into its own worktree, before it reports.
///
/// It exists because §6.7 gives `changed_paths` exactly one source — a git diff of the child's
/// worktree — so a child that calls nothing but `report` leaves that set **empty by construction**,
/// and with it `scope_violations` and `result_commits`. A matrix of such children cannot tell a
/// marion that diffs a worktree from one that never opens it.
///
/// The Responses wire has carried its own edit step since M1 ([`Script::child_patch`], a
/// `tools.apply_patch` call). This is the same idea for a wire whose harness edits through an
/// ordinary declared tool instead, and it is deliberately **not** a `Script`-wide field: the tool's
/// name, its argument schema and whether the harness declares it at all are per-harness facts, and
/// a wire whose harness declares no write tool must not be handed a call a real model could never
/// have made.
#[derive(Debug, Clone)]
pub struct EditTurn {
    /// The harness's own write tool, in the model-facing spelling that wire declares it under —
    /// `write` on opencode 1.17.3, measured in its `tools[].function.name`.
    pub tool: String,
    /// Arguments for that call, in the tool's own schema (`{filePath, content}` on opencode).
    pub args: Value,
}

/// The root's script, and how a request belonging to the root is told from one belonging to the
/// child.
#[derive(Debug, Clone)]
pub struct RootScript {
    /// A string present in the **root's prompt and nowhere in the child's**.
    ///
    /// **This is shape dispatch, not arrival order, and the distinction is the one this crate's
    /// module docs are about.** The discriminator is a property of the request body — the node's
    /// own task, which every harness replays in full on every turn — so replaying a run's requests
    /// backwards yields the same answers, exactly as [`classify_root`] and [`classify_child`] do.
    /// Counting requests, or assuming the root's arrive first, would break on the very first
    /// same-harness cell: the child's whole run happens *inside* the root's `spawn` call, so the
    /// two conversations are interleaved on one wire by construction.
    ///
    /// A root's transcript also carries the *child's* prompt, inside the `spawn` arguments — which
    /// is why the marker has to live on the root's side of that asymmetry and not the child's.
    pub marker: String,
    pub turn: RootTurn,
}

/// The key that marks a placeholder in a [`ScriptedCall`]'s arguments.
///
/// `{"$marion_handle": 0}` stands for *"the `task_id` the **first** handle in this transcript
/// named"*. It exists because fan-in's second half cannot be canned: a `wait` addresses a child by
/// an id marion mints at spawn time, so a script authored before the run does not know it and a
/// real model would read it out of the tool result it was just handed. This reads it from the same
/// place, out of the request body, which keeps [`Script::respond`] a pure function of
/// `(wire, body)` exactly as everything else here is.
pub const HANDLE_KEY: &str = "$marion_handle";

/// The sentence fragment a handle is announced in — `bridge::background_result`'s wording.
///
/// Anchored on `with task_id` rather than on the bare key, and that is the whole point: a
/// *contract* also carries a `"task_id"` field, and a `wait` that resolved to the id of a child
/// whose contract had already come back would wait on a finished node instead of the pending one.
const HANDLE_PREAMBLE: &str = "with task_id ";

/// One tool call in a node's script.
#[derive(Debug, Clone)]
pub struct ScriptedCall {
    /// The tool's name in **this wire's** spelling — see [`RootTurn::tool`], which says how the
    /// four harnesses disagree.
    pub tool: String,
    /// Arguments, possibly containing [`HANDLE_KEY`] placeholders.
    pub args: Value,
}

impl ScriptedCall {
    /// A helper for the common two-field call.
    pub fn new(tool: impl Into<String>, args: Value) -> Self {
        Self {
            tool: tool.into(),
            args,
        }
    }
}

/// **A node that makes more than one call**, told from the other nodes in the run by a marker.
///
/// [`RootScript`] is a two-step machine — one call, then a closing message — which is every shape
/// M1 and the cross-product matrix needed. Fan-in is not that shape: a root that spawns two
/// children in the background and then collects both makes **four** calls, and the two children
/// under it must be distinguishable from each other or a test cannot say whose report is whose.
///
/// # Which node a request belongs to
///
/// [`Self::marker`], on exactly the terms [`RootScript::marker`] states: a string in this node's
/// own task text, which every harness replays in full on every turn, so the answer is a property of
/// the request rather than of arrival order.
///
/// **The markers are not disjoint across nodes, and the resolution is positional.** A root's
/// transcript carries its children's prompts inside the `spawn` arguments it sent — and, once a
/// `wait` returns, inside the contract's `instructions` too — so a root's body matches its
/// children's markers as well as its own. [`Script::respond`] therefore takes the **first**
/// matching entry, and a caller lists the root before its children. A child's body carries only its
/// own task, so nothing matches a child that is not that child.
///
/// # Which step of the script
///
/// The **call ids this script authored**, quoted back. Turn `i` is emitted under
/// [`Self::call_id`], and the next turn is the first `i` whose id is not yet anywhere in the body —
/// which is a function of the transcript, so replaying a run's turns in any order yields the same
/// answers. Ids are fixed-width so that no turn's id is a substring of another's.
///
/// Two-digit numbering caps a script at 100 turns, which is far past the point where a canned
/// script is the wrong tool.
///
/// # Wires
///
/// Anthropic, Responses and Chat Completions, which are the three that let the *caller* choose a
/// call id. Gemini's `functionCall` carries none, so there is nothing to recognise a repeat by;
/// a Gemini request reaching this script is answered with a sentence saying so rather than with a
/// turn, because a silent wrong turn on that wire is the failure mode `classify_root`'s own doc
/// spent a paragraph on.
#[derive(Debug, Clone)]
pub struct NodeScript {
    /// A string present in **this node's** task text. See the type's doc for the overlap rule.
    pub marker: String,
    /// The stem of every call id this node authors. Must be unique across a [`Script`]'s nodes,
    /// and must not be a substring of another node's stem.
    pub call_prefix: String,
    /// The calls, in order.
    pub turns: Vec<ScriptedCall>,
    /// What the node says once every call's result is in its transcript.
    pub final_text: String,
}

impl NodeScript {
    /// The id turn `i` is emitted under.
    pub fn call_id(&self, i: usize) -> String {
        format!("{}_{:02}", self.call_prefix, i)
    }

    /// The first turn whose id is not yet in the transcript, or `None` once all of them are.
    fn next_turn(&self, body: &Value) -> Option<usize> {
        (0..self.turns.len()).find(|i| !carries(body, &self.call_id(*i)))
    }

    fn respond(&self, wire: Wire, body: &Value) -> String {
        let Some(i) = self.next_turn(body) else {
            return match wire {
                Wire::Anthropic => anthropic::text_turn(&self.final_text),
                Wire::Responses => responses::final_message(&self.final_text),
                Wire::OpenAi => openai::text_turn(&self.final_text),
                Wire::Gemini { streaming } => gemini::text_turn(&self.final_text, streaming),
            };
        };
        let call = &self.turns[i];
        let id = self.call_id(i);
        let args = resolve_handles(&call.args, body);
        match wire {
            Wire::Anthropic => anthropic::tool_use_turn(&call.tool, &id, &args),
            Wire::Responses => responses::mcp_call(&call.tool, &args, &id),
            Wire::OpenAi => openai::tool_call_turn(&call.tool, &id, &args),
            // Loud rather than plausible: see the type's doc.
            Wire::Gemini { streaming } => gemini::text_turn(
                &format!(
                    "the canned provider has no multi-call script for the gemini wire, because a \
                     function call there carries no caller-chosen id to recognise a repeat by; \
                     node {:?} asked for turn {i}",
                    self.marker
                ),
                streaming,
            ),
        }
    }
}

/// Replace every `{"$marion_handle": k}` in `args` with the k-th handle this transcript announced.
///
/// An unresolvable placeholder becomes the string `"<no handle 2 in this transcript>"` rather than
/// disappearing or being guessed at: marion answers a `wait` on an id it never issued with a
/// sentence, so the run fails naming the missing handle instead of silently waiting on something
/// else.
fn resolve_handles(args: &Value, body: &Value) -> Value {
    fn walk(v: &Value, handles: &[String]) -> Value {
        match v {
            Value::Object(o) => match o.get(HANDLE_KEY).and_then(Value::as_u64) {
                Some(k) => match handles.get(k as usize) {
                    Some(id) => Value::String(id.clone()),
                    None => Value::String(format!("<no handle {k} in this transcript>")),
                },
                None => Value::Object(
                    o.iter()
                        .map(|(k, v)| (k.clone(), walk(v, handles)))
                        .collect(),
                ),
            },
            Value::Array(a) => Value::Array(a.iter().map(|v| walk(v, handles)).collect()),
            other => other.clone(),
        }
    }
    walk(args, &handles_in(body))
}

/// Every handle id announced in `body`, first mention first, without repeats.
///
/// A scan over the transcript's *strings* rather than over its serialized form, because the wires
/// nest a tool result to different depths — codex wraps the MCP result in an `output` string that
/// itself contains JSON — and one more level of escaping would defeat a scan over the encoded
/// document. Whatever the depth, the announcement is a string somewhere.
fn handles_in(body: &Value) -> Vec<String> {
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::String(s) => {
                let mut rest = s.as_str();
                while let Some(at) = rest.find(HANDLE_PREAMBLE) {
                    rest = &rest[at + HANDLE_PREAMBLE.len()..];
                    // The quotes around the id may be escaped once, twice or not at all depending
                    // on how deep the wire nested the tool result. Skip the punctuation, take the
                    // id.
                    let id: String = rest
                        .trim_start_matches(['\\', '"'])
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
                        .collect();
                    if !id.is_empty() && !out.contains(&id) {
                        out.push(id);
                    }
                }
            }
            Value::Array(a) => a.iter().for_each(|v| walk(v, out)),
            Value::Object(o) => o.values().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(body, &mut out);
    out
}

/// Does any string anywhere in `body` contain `needle`?
///
/// Whole-body rather than a per-wire path into "the user's first message", because the four wires
/// put the prompt in four places (`messages[].content[].text`, `input[].content[].text`,
/// `contents[].parts[].text`, `messages[].content`) and three of them also carry it again in a
/// system instruction. One scan is both simpler and strictly harder to fool.
pub(crate) fn carries(body: &Value, needle: &str) -> bool {
    match body {
        Value::String(s) => s.contains(needle),
        Value::Array(a) => a.iter().any(|v| carries(v, needle)),
        Value::Object(o) => o.values().any(|v| carries(v, needle)),
        _ => false,
    }
}

/// The canned behaviour of one M1 run, as data.
///
/// Held as a struct rather than hard-coded constants so an integration test can point the child's
/// patch at a path that actually exists in its own fixture repo.
#[derive(Debug, Clone)]
pub struct Script {
    /// The tool the root calls on its first turn, in the harness's own spelling.
    ///
    /// Parameterised so a test can aim the root at a verb that is **not** in
    /// `ROOT_ALLOWED_TOOLS` — which is the only way to provoke a real inbound `can_use_tool`
    /// frame from the CLI (S9, design §11 item 14). The M1 hop leaves it at `spawn`.
    pub root_tool: String,
    /// Arguments the root passes to [`Script::root_tool`].
    pub root_tool_input: Value,
    /// The root's closing text turn.
    pub root_final_text: String,
    /// A write into the worktree taken **before** [`Script::root_tool`] is called, on the Anthropic
    /// wire — see [`EditTurn`].
    ///
    /// This wire's script is shared by a Claude Code root and a Claude Code child (the two-step
    /// shape is the same and only the tool differs), and only the child has a worktree to write
    /// into. `None` — the default — is the two-step node every existing caller drives.
    pub anthropic_edit: Option<EditTurn>,
    /// The patch the child feeds to `tools.apply_patch` (a string — S6).
    pub child_patch: String,
    /// Code-mode JavaScript to send *instead of* the `apply_patch` wrapper on the child's first
    /// `exec` call.
    ///
    /// Parameterised for the same reason as [`Script::root_tool`]: §9's M1 criterion 6 needs the
    /// child's tool call to be a `tools.exec_command` that is **still running when `exec` yields**
    /// (§11 item 18 case B), which is the only shape that leaks a descendant at timeout expiry.
    /// `None` keeps the M1 hop's patch step.
    pub child_exec_js: Option<String>,
    /// The `narrative` the child passes to marion's `report`.
    pub child_narrative: String,
    /// The child's final assistant message. Under `--output-schema` this is delivered verbatim to
    /// `--output-last-message`, so the default is a schema document, not prose.
    pub child_final_text: String,
    /// marion's `report`, in the spelling a **gemini** child sees: `mcp_<server>_<tool>` with
    /// single underscores (S12). A field rather than a constant for the same reason
    /// [`Script::root_tool`] is one — and because the server alias is the operator's to choose.
    pub gemini_report_tool: String,
    /// Arguments the gemini child passes to [`Script::gemini_report_tool`].
    pub gemini_report_args: Value,
    /// A write into the worktree, taken **before** the report — see [`EditTurn`]. `None` — the
    /// default — is the two-step child every existing caller drives.
    pub gemini_edit: Option<EditTurn>,
    /// The gemini child's closing text turn.
    pub gemini_final_text: String,
    /// What to answer a Gemini request that declares no tools — in practice the CLI's model-routing
    /// classifier call. See [`classify_gemini`]: the schema of a real verdict was never captured,
    /// so this is a placeholder whose only guaranteed property is that it is well formed and
    /// terminal. Parameterised so an adapter that *does* learn the schema can supply it without
    /// touching this crate.
    pub gemini_router_verdict: String,
    /// marion's `report`, in the spelling an **opencode** child sees: `<serverName>_<toolName>`
    /// (S13). Distinct from the gemini spelling, and from the unprefixed `report` that opencode
    /// sends over JSON-RPC to the MCP server itself.
    pub openai_report_tool: String,
    /// Arguments the opencode child passes to [`Script::openai_report_tool`].
    pub openai_report_args: Value,
    /// A write into the worktree, taken **before** the report — see [`EditTurn`].
    ///
    /// `None` — the default — is the two-step child every existing caller drives, whose transcript
    /// is `report` and then a closing message.
    pub openai_edit: Option<EditTurn>,
    /// The opencode child's closing text turn.
    pub openai_final_text: String,
    /// A **second** node in the same run: the root, whose requests reach the same provider.
    ///
    /// `None` — the default — means every request this provider sees belongs to one node, which is
    /// what `m1_hop` and `harness_matrix` need (in `m1_hop` the root is the only Anthropic speaker
    /// and the child the only Responses speaker, so the wire already separates them). It is `Some`
    /// for the cross-product matrix, where the root's harness may be the child's.
    pub root: Option<RootScript>,
    /// **Nodes that make more than one call**, consulted before everything above.
    ///
    /// Empty — the default — leaves the rest of this struct's behaviour exactly as it was. A
    /// non-empty list takes over for every request whose body carries one of its markers, in list
    /// order; see [`NodeScript`] for why the order is load-bearing and why a root belongs first.
    pub nodes: Vec<NodeScript>,
}

impl Default for Script {
    fn default() -> Self {
        let narrative = "Added the M1 marker file under src/.";
        Self {
            root_tool: "mcp__marion__spawn".to_string(),
            root_tool_input: json!({
                "agent_type": "codex-impl",
                "prompt": "Add the M1 marker file under src/ and report back.",
                "acceptance_criteria": ["a file exists under src/ containing the M1 marker"],
                "writable_scope": ["src/**"],
            }),
            root_final_text: "The child completed the task and reported back. M1 hop done."
                .to_string(),
            anthropic_edit: None,
            child_patch: "*** Begin Patch\n*** Add File: src/marion_m1.txt\n\
                          +marion M1: written by the canned codex child\n*** End Patch"
                .to_string(),
            child_exec_js: None,
            child_narrative: narrative.to_string(),
            child_final_text: json!({"narrative": narrative, "result_commits": []}).to_string(),
            gemini_report_tool: "mcp_marion_report".to_string(),
            gemini_report_args: json!({"narrative": narrative}),
            gemini_edit: None,
            gemini_final_text: "Reported back through marion. Done.".to_string(),
            gemini_router_verdict: json!({"model_choice": "flash", "reasoning": "canned"})
                .to_string(),
            openai_report_tool: "marion_report".to_string(),
            openai_report_args: json!({"narrative": narrative}),
            openai_edit: None,
            openai_final_text: "Reported back through marion. Done.".to_string(),
            root: None,
            nodes: Vec::new(),
        }
    }
}

impl Script {
    /// Produce the SSE body for one request, on whichever wire it arrived.
    ///
    /// Three decisions, in this order, and every one of them a function of `(wire, body)`:
    ///
    /// 1. **is this a node's turn at all?** Two wires carry an auxiliary request that is not — Claude
    ///    Code's concurrent session-title generation and gemini's model-routing classifier probe.
    ///    Both are recognised by carrying no tools, and both are answered with their fixed stub
    ///    before anything asks whose turn it is, because neither belongs to a node.
    /// 2. **whose turn is it?** [`RootScript::marker`], when a root is scripted at all.
    /// 3. **which step of that node's script?** the per-wire classifiers, unchanged.
    pub fn respond(&self, wire: Wire, body: &Value) -> String {
        match wire {
            Wire::Anthropic if classify_anthropic(body) == RequestKind::SessionTitle => {
                return anthropic::session_title_stub();
            }
            Wire::Gemini { streaming } if classify_gemini(body) == GeminiKind::RouterProbe => {
                return gemini::text_turn(&self.gemini_router_verdict, streaming);
            }
            _ => {}
        }
        // **Before the two-step scripts**, and first-match-wins: a root's transcript carries its
        // children's task text too, so the entries are ordered rather than assumed disjoint (see
        // [`NodeScript`]).
        if let Some(node) = self.nodes.iter().find(|n| carries(body, &n.marker)) {
            return node.respond(wire, body);
        }
        if let Some(root) = &self.root
            && carries(body, &root.marker)
        {
            return root.turn.respond(wire, body);
        }
        match wire {
            Wire::Anthropic => self.respond_anthropic(body),
            Wire::Responses => self.respond_responses(body),
            Wire::Gemini { streaming } => self.respond_gemini(body, streaming),
            Wire::OpenAi => self.respond_openai(body),
        }
    }

    fn respond_anthropic(&self, body: &Value) -> String {
        if classify_anthropic(body) == RequestKind::SessionTitle {
            return anthropic::session_title_stub();
        }
        // Three steps when an edit is scripted, and every one of them a function of the transcript,
        // so replaying a run's turns backwards yields the same answers. `classify_root`'s
        // any-tool_result rule cannot express this shape — the write's own result would end the
        // run — so the edit path asks after each tool by name instead.
        if let Some(edit) = &self.anthropic_edit {
            if anthropic_called(body, &self.root_tool) {
                return anthropic::text_turn(&self.root_final_text);
            }
            // The report is consulted first and not only for ordering: a child whose write never
            // landed still reaches `report`, and re-issuing the edit against a transcript that
            // already carries the report would send it round that loop forever.
            if anthropic_called(body, &edit.tool) {
                return anthropic::tool_use_turn(
                    &self.root_tool,
                    ROOT_TOOL_USE_ID,
                    &self.root_tool_input,
                );
            }
            return anthropic::tool_use_turn(&edit.tool, EDIT_TOOL_USE_ID, &edit.args);
        }
        match classify_root(body) {
            RootStep::Delegate => {
                anthropic::tool_use_turn(&self.root_tool, ROOT_TOOL_USE_ID, &self.root_tool_input)
            }
            RootStep::Finish => anthropic::text_turn(&self.root_final_text),
        }
    }

    fn respond_responses(&self, body: &Value) -> String {
        match classify_child(body) {
            ChildStep::ApplyPatch => match &self.child_exec_js {
                Some(js) => responses::exec_call(js, PATCH_CALL_ID),
                None => responses::apply_patch_call(&self.child_patch, PATCH_CALL_ID),
            },
            ChildStep::Report => responses::report_call(&self.child_narrative, REPORT_CALL_ID),
            ChildStep::Finish => responses::final_message(&self.child_final_text),
        }
    }

    fn respond_gemini(&self, body: &Value, streaming: bool) -> String {
        match classify_gemini(body) {
            GeminiKind::RouterProbe => gemini::text_turn(&self.gemini_router_verdict, streaming),
            GeminiKind::ScriptedTurn => {
                // The edit comes first, on the same terms as the Chat Completions path below:
                // `classify_gemini_step` answers "has this tool been called yet" for whatever name
                // it is handed, and the report is consulted first so a child whose write never
                // landed still finishes rather than looping.
                if let Some(edit) = &self.gemini_edit
                    && classify_gemini_step(body, &self.gemini_report_tool) == GeminiStep::Report
                    && classify_gemini_step(body, &edit.tool) == GeminiStep::Report
                {
                    return gemini::function_call_turn(&edit.tool, &edit.args, streaming);
                }
                match classify_gemini_step(body, &self.gemini_report_tool) {
                    GeminiStep::Report => gemini::function_call_turn(
                        &self.gemini_report_tool,
                        &self.gemini_report_args,
                        streaming,
                    ),
                    GeminiStep::Finish => gemini::text_turn(&self.gemini_final_text, streaming),
                }
            }
        }
    }

    fn respond_openai(&self, body: &Value) -> String {
        // The edit comes first, and only when one is scripted. [`classify_openai_step`] answers
        // "has this tool been called yet" for whatever name it is handed, so the extra step needs
        // no second predicate and keeps the property the first one has: it is a function of the
        // transcript, so replaying a run's turns backwards yields the same answers.
        // The report is consulted first and not only for ordering: a child whose write never
        // landed still reaches `report`, and re-issuing the edit against a transcript that already
        // carries the report would send it round that loop forever instead of finishing.
        if let Some(edit) = &self.openai_edit
            && classify_openai_step(body, &self.openai_report_tool) == OpenAiStep::Report
            && classify_openai_step(body, &edit.tool) == OpenAiStep::Report
        {
            return openai::tool_call_turn(&edit.tool, EDIT_CALL_ID, &edit.args);
        }
        match classify_openai_step(body, &self.openai_report_tool) {
            OpenAiStep::Report => openai::tool_call_turn(
                &self.openai_report_tool,
                REPORT_CALL_ID,
                &self.openai_report_args,
            ),
            OpenAiStep::Finish => openai::text_turn(&self.openai_final_text),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user_turn() -> Value {
        json!({
            "model": "claude",
            "tools": [{"name": "mcp__marion__spawn"}],
            "messages": [{"role": "user", "content": [{"type": "text", "text": "delegate"}]}]
        })
    }

    fn after_spawn_returned() -> Value {
        let mut b = user_turn();
        b["messages"].as_array_mut().unwrap().push(json!({
            "role": "assistant",
            "content": [{"type": "tool_use", "id": ROOT_TOOL_USE_ID,
                         "name": "mcp__marion__spawn", "input": {}}]
        }));
        b["messages"].as_array_mut().unwrap().push(json!({
            "role": "user",
            "content": [{"type": "tool_result", "tool_use_id": ROOT_TOOL_USE_ID,
                         "content": "{\"state\":\"ok\"}"}]
        }));
        b
    }

    #[test]
    fn the_root_delegates_before_anything_has_come_back() {
        assert_eq!(classify_root(&user_turn()), RootStep::Delegate);
    }

    #[test]
    fn the_root_stops_once_the_transcript_carries_the_spawn_result() {
        assert_eq!(classify_root(&after_spawn_returned()), RootStep::Finish);
    }

    #[test]
    fn root_steps_are_a_function_of_the_body_not_of_arrival_order() {
        // Replay the *second* turn first. A counting provider would answer it with `spawn`,
        // spawn a second child, and never end the run.
        let s = Script::default();
        let second = s.respond(Wire::Anthropic, &after_spawn_returned());
        let first = s.respond(Wire::Anthropic, &user_turn());
        assert!(
            second.contains("end_turn"),
            "the later turn must still end the run"
        );
        assert!(
            first.contains("mcp__marion__spawn"),
            "the earlier turn must still delegate"
        );
    }

    #[test]
    fn the_concurrent_title_request_never_consumes_the_spawn_turn() {
        // The exact failure the crate docs describe: title request racing turn one.
        let title = json!({
            "model": "claude", "tools": [],
            "messages": [{"role": "user", "content": [{"type": "text", "text": "hi"}]}],
            "output_config": {"format": {"type": "json_schema"}}
        });
        let out = Script::default().respond(Wire::Anthropic, &title);
        assert!(!out.contains("mcp__marion__spawn"));
        assert!(
            out.contains("marion m1"),
            "it gets the fixed title stub instead"
        );
    }

    fn child_input(items: Value) -> Value {
        json!({"model": "gpt-5.6-sol", "input": items})
    }

    #[test]
    fn the_child_patches_first() {
        let developer_catalogue = json!([{
            "type": "message", "role": "developer",
            "content": [{"type": "input_text",
                         "text": "additional_tools: exec, mcp__marion__report"}]
        }]);
        assert_eq!(
            classify_child(&child_input(developer_catalogue)),
            ChildStep::ApplyPatch,
            "the tool catalogue names exec and report on turn one; naming is not evidence of use"
        );
    }

    #[test]
    fn the_child_reports_once_the_patch_call_is_in_the_transcript() {
        let items = json!([
            {"type": "custom_tool_call", "call_id": PATCH_CALL_ID, "name": "exec", "input": "…"},
            {"type": "custom_tool_call_output", "call_id": PATCH_CALL_ID, "output": "ok"},
        ]);
        assert_eq!(classify_child(&child_input(items)), ChildStep::Report);
    }

    #[test]
    fn the_child_finishes_once_report_has_been_called() {
        let items = json!([
            {"type": "custom_tool_call", "call_id": PATCH_CALL_ID, "name": "exec", "input": "…"},
            {"type": "function_call", "call_id": REPORT_CALL_ID, "name": "report",
             "namespace": "mcp__marion", "arguments": "{}"},
            {"type": "function_call_output", "call_id": REPORT_CALL_ID, "output": "ok"},
        ]);
        assert_eq!(classify_child(&child_input(items)), ChildStep::Finish);
    }

    #[test]
    fn a_report_surfaced_as_an_mcp_tool_call_item_also_counts() {
        // S6 shows codex echoing the MCP result as an `mcp_tool_call` item rather than a
        // function_call/output pair; missing that spelling would loop the child forever.
        let items = json!([
            {"type": "custom_tool_call", "call_id": PATCH_CALL_ID, "name": "exec"},
            {"type": "mcp_tool_call", "server": "marion", "tool": "report", "result": "ok"},
        ]);
        assert_eq!(classify_child(&child_input(items)), ChildStep::Finish);
    }

    #[test]
    fn the_child_script_emits_a_string_patch_then_report_then_a_schema_document() {
        let s = Script::default();
        assert!(
            s.respond(Wire::Responses, &child_input(json!([])))
                .contains("tools.apply_patch(\\\"")
        );
        let items = json!([{"type": "custom_tool_call", "call_id": PATCH_CALL_ID}]);
        assert!(
            s.respond(Wire::Responses, &child_input(items))
                .contains("\"namespace\":\"mcp__marion\"")
        );
        let done = json!([{"type": "mcp_tool_call", "tool": "report"}]);
        assert!(
            s.respond(Wire::Responses, &child_input(done))
                .contains("result_commits")
        );
    }

    #[test]
    fn a_scripted_exec_body_replaces_the_patch_step_and_keeps_its_call_id() {
        // The call_id has to survive the substitution: `classify_child` recognises the step's echo
        // by that id, so a different one would loop the child on `ApplyPatch` forever.
        let s = Script {
            child_exec_js: Some("await tools.exec_command({cmd: \"sleep 900\"});".into()),
            ..Script::default()
        };
        let out = s.respond(Wire::Responses, &child_input(json!([])));
        assert!(out.contains("exec_command"));
        assert!(!out.contains("apply_patch"));
        assert!(out.contains(PATCH_CALL_ID));
    }

    #[test]
    fn wires_are_told_apart_by_body_first_then_path() {
        assert_eq!(
            classify_wire("/x", &json!({"messages": []})),
            Some(Wire::Anthropic)
        );
        assert_eq!(
            classify_wire("/x", &json!({"input": []})),
            Some(Wire::Responses)
        );
        assert_eq!(
            classify_wire("/v1/messages", &json!({})),
            Some(Wire::Anthropic)
        );
        assert_eq!(
            classify_wire("/v1/responses", &json!({})),
            Some(Wire::Responses)
        );
        assert_eq!(classify_wire("/health", &json!({})), None);
    }

    // --- the four wires ----------------------------------------------------------------------

    /// The four measured request shapes, each with the path its harness actually uses.
    fn measured_bodies() -> [(&'static str, &'static str, Value); 4] {
        [
            (
                "anthropic",
                "/v1/messages",
                json!({
                    "model": "claude", "max_tokens": 1024, "stream": true,
                    "tools": [{"name": "mcp__marion__spawn", "input_schema": {"type": "object"}}],
                    "messages": [{"role": "user", "content": [{"type": "text", "text": "go"}]}],
                }),
            ),
            (
                "responses",
                "/v1/responses",
                json!({"model": "gpt-5.6-sol", "input": [], "stream": true}),
            ),
            (
                "gemini",
                "/v1beta/models/gemini-3.5-flash:streamGenerateContent?alt=sse",
                json!({
                    "contents": [{"role": "user", "parts": [{"text": "go"}]}],
                    "systemInstruction": {"parts": [{"text": "you are"}]},
                    "tools": [{"functionDeclarations": [{"name": "mcp_marion_report"}]}],
                }),
            ),
            (
                "openai",
                "/v1/chat/completions",
                json!({
                    "model": "fake-1", "stream": true,
                    "tools": [{"type": "function", "function": {
                        "name": "marion_report", "parameters": {"type": "object"}}}],
                    "messages": [{"role": "user", "content": "go"}],
                }),
            ),
        ]
    }

    #[test]
    fn all_four_wires_classify_unambiguously_and_no_body_answers_to_two() {
        let bodies = measured_bodies();
        for (expected, path, body) in &bodies {
            let wire = classify_wire(path, body).expect("every measured body routes");
            assert_eq!(&wire_name(wire), expected, "on its own path: {path}");
            // The body is the evidence: every *other* harness's path must not change the verdict.
            for (_, other_path, _) in &bodies {
                let under_other = classify_wire(other_path, body).expect("still routes");
                assert_eq!(
                    wire_name(under_other),
                    *expected,
                    "{expected} body re-routed by the path {other_path}"
                );
            }
        }
        // And the four verdicts are four, not three with a collision.
        let mut names: Vec<&str> = bodies
            .iter()
            .map(|(_, p, b)| wire_name(classify_wire(p, b).unwrap()))
            .collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 4, "two shapes collapsed onto one wire");
    }

    #[test]
    fn the_two_wires_that_share_messages_are_split_on_their_tool_declarations() {
        // The only genuine ambiguity in the set: both bodies carry a top-level `messages` array,
        // and each arrives on the *other* one's path. Shape must win both times.
        let anthropic = json!({
            "max_tokens": 1024,
            "tools": [{"name": "t", "input_schema": {"type": "object"}}],
            "messages": [{"role": "user", "content": [{"type": "text", "text": "go"}]}],
        });
        let openai = json!({
            "tools": [{"type": "function", "function": {"name": "t", "parameters": {}}}],
            "messages": [{"role": "user", "content": "go"}],
        });
        assert_eq!(
            classify_wire("/v1/chat/completions", &anthropic),
            Some(Wire::Anthropic),
            "`input_schema` is Anthropic's tool shape whatever the path says"
        );
        assert_eq!(
            classify_wire("/v1/messages", &openai),
            Some(Wire::OpenAi),
            "`tools[].function` is OpenAI's tool shape whatever the path says"
        );
    }

    #[test]
    fn the_transcript_splits_them_when_the_tool_declarations_do_not() {
        // A turn whose tools have been stripped still carries its own transcript shape.
        let anthropic = json!({"messages": [
            {"role": "assistant", "content": [{"type": "tool_use", "id": "t", "name": "x"}]}]});
        let openai = json!({"messages": [
            {"role": "assistant", "tool_calls": [{"id": "c", "type": "function",
                                                  "function": {"name": "x", "arguments": "{}"}}]},
            {"role": "tool", "tool_call_id": "c", "content": "ok"}]});
        assert_eq!(classify_wire("/x", &anthropic), Some(Wire::Anthropic));
        assert_eq!(classify_wire("/x", &openai), Some(Wire::OpenAi));
    }

    #[test]
    fn a_bare_messages_array_still_falls_back_to_anthropic_unless_the_path_says_otherwise() {
        // Neither harness sends this; the tie is broken by configuration, consulted last.
        assert_eq!(
            classify_wire("/x", &json!({"messages": []})),
            Some(Wire::Anthropic)
        );
        assert_eq!(
            classify_wire("/v1/chat/completions", &json!({"messages": []})),
            Some(Wire::OpenAi)
        );
    }

    #[test]
    fn the_gemini_endpoint_selects_the_framing_and_only_the_framing() {
        let body = json!({"contents": []});
        assert_eq!(
            classify_wire("/v1beta/models/m:streamGenerateContent?alt=sse", &body),
            Some(Wire::Gemini { streaming: true })
        );
        assert_eq!(
            classify_wire("/v1beta/models/m:generateContent", &body),
            Some(Wire::Gemini { streaming: false })
        );
        // The model id in the path is never matched: S12 measured `-m gemini-2.5-flash` arriving
        // as `gemini-3.5-flash`, so any id would do here.
        assert_eq!(
            classify_wire("/v1beta/models/anything-at-all:generateContent", &body),
            Some(Wire::Gemini { streaming: false })
        );
    }

    // --- the gemini child --------------------------------------------------------------------

    fn gemini_turn(parts: Value) -> Value {
        json!({
            "contents": [{"role": "user", "parts": [{"text": "do the thing"}]},
                         {"role": "model", "parts": parts}],
            "systemInstruction": {"parts": [{"text": "tools: mcp_marion_report"}]},
            "tools": [{"functionDeclarations": [{"name": "mcp_marion_report"}]}],
        })
    }

    fn gemini_first_turn() -> Value {
        json!({
            "contents": [{"role": "user", "parts": [{"text": "do the thing"}]}],
            "systemInstruction": {"parts": [{"text": "you may call mcp_marion_report"}]},
            "tools": [{"functionDeclarations": [{"name": "mcp_marion_report"}]}],
        })
    }

    fn gemini_after_report() -> Value {
        let mut b = gemini_turn(json!([{"functionCall": {"name": "mcp_marion_report",
                                                         "args": {"narrative": "x"}}}]));
        b["contents"].as_array_mut().unwrap().push(json!({
            "role": "user",
            "parts": [{"functionResponse": {"name": "mcp_marion_report",
                                            "response": {"state": "ok"}}}]
        }));
        b
    }

    #[test]
    fn the_gemini_child_reports_before_anything_has_come_back() {
        assert_eq!(
            classify_gemini_step(&gemini_first_turn(), "mcp_marion_report"),
            GeminiStep::Report,
            "the tool is named in `tools` and in the system instruction on turn one already"
        );
    }

    #[test]
    fn the_gemini_child_stops_once_the_transcript_carries_the_function_response() {
        assert_eq!(
            classify_gemini_step(&gemini_after_report(), "mcp_marion_report"),
            GeminiStep::Finish
        );
    }

    #[test]
    fn a_gemini_call_to_some_other_tool_is_not_evidence_of_reporting() {
        // A trusted gemini child also has its core tools; one of them returning proves nothing.
        let other = gemini_turn(json!([{"functionCall": {"name": "read_file", "args": {}}}]));
        assert_eq!(
            classify_gemini_step(&other, "mcp_marion_report"),
            GeminiStep::Report
        );
    }

    #[test]
    fn gemini_steps_are_a_function_of_the_body_not_of_arrival_order() {
        // Replay the *second* turn first. A counting provider would answer it with another
        // `report` call, and the child would report twice and never finish.
        let s = Script::default();
        let second = s.respond(Wire::Gemini { streaming: true }, &gemini_after_report());
        let first = s.respond(Wire::Gemini { streaming: true }, &gemini_first_turn());
        assert!(
            second.contains(&s.gemini_final_text) && !second.contains("functionCall"),
            "the later turn must still end the run"
        );
        assert!(
            first.contains("\"functionCall\""),
            "the earlier turn must still report"
        );
        assert!(first.contains("mcp_marion_report"));
    }

    #[test]
    fn the_gemini_router_probe_is_answered_rather_than_left_to_hang() {
        // S12 gotcha (a): with no explicit `-m` the CLI asks a flash-lite model, over non-streaming
        // `:generateContent`, for a routing verdict. A reply it cannot use cost 5 retries and a
        // hang. It has no tools, which is exactly what tells it apart from a scripted turn.
        let probe = json!({
            "contents": [{"role": "user", "parts": [{"text": "route this"}]}],
            "generationConfig": {"responseMimeType": "application/json"},
        });
        assert_eq!(classify_gemini(&probe), GeminiKind::RouterProbe);
        assert_eq!(
            classify_gemini(&gemini_first_turn()),
            GeminiKind::ScriptedTurn
        );

        let out = Script::default().respond(Wire::Gemini { streaming: false }, &probe);
        assert!(
            !out.contains("functionCall"),
            "the classifier must never be handed the scripted tool call"
        );
        let v: Value = serde_json::from_str(&out).expect(":generateContent answers plain JSON");
        assert_eq!(
            v["candidates"][0]["finishReason"], "STOP",
            "a terminal answer is the whole point: an unusable one is a five-retry hang"
        );
    }

    // --- the opencode child ------------------------------------------------------------------

    fn openai_first_turn() -> Value {
        json!({
            "model": "fake-1", "stream": true,
            "tools": [{"type": "function", "function": {
                "name": "marion_report", "parameters": {"type": "object"}}}],
            "messages": [{"role": "system", "content": "you may call marion_report"},
                         {"role": "user", "content": "do the thing"}],
        })
    }

    fn openai_after_report() -> Value {
        let mut b = openai_first_turn();
        let messages = b["messages"].as_array_mut().unwrap();
        messages.push(json!({
            "role": "assistant", "content": null,
            "tool_calls": [{"id": REPORT_CALL_ID, "type": "function", "function": {
                "name": "marion_report", "arguments": "{\"narrative\":\"x\"}"}}],
        }));
        messages.push(json!({
            "role": "tool", "tool_call_id": REPORT_CALL_ID, "name": "marion_report",
            "content": "{\"state\":\"ok\"}",
        }));
        b
    }

    #[test]
    fn the_opencode_child_reports_before_anything_has_come_back() {
        assert_eq!(
            classify_openai_step(&openai_first_turn(), "marion_report"),
            OpenAiStep::Report,
            "the tool is named in `tools` and in the system message on turn one already"
        );
    }

    #[test]
    fn the_opencode_child_stops_once_the_transcript_carries_the_tool_call() {
        assert_eq!(
            classify_openai_step(&openai_after_report(), "marion_report"),
            OpenAiStep::Finish
        );
    }

    #[test]
    fn an_opencode_call_to_some_other_tool_is_not_evidence_of_reporting() {
        let mut b = openai_first_turn();
        b["messages"].as_array_mut().unwrap().push(json!({
            "role": "assistant",
            "tool_calls": [{"id": "c9", "type": "function",
                            "function": {"name": "read", "arguments": "{}"}}],
        }));
        assert_eq!(
            classify_openai_step(&b, "marion_report"),
            OpenAiStep::Report
        );
    }

    #[test]
    fn openai_steps_are_a_function_of_the_body_not_of_arrival_order() {
        // Replay the *second* turn first, as with every other wire in this file.
        let s = Script::default();
        let second = s.respond(Wire::OpenAi, &openai_after_report());
        let first = s.respond(Wire::OpenAi, &openai_first_turn());
        assert!(
            second.contains("\"finish_reason\":\"stop\"") && !second.contains("tool_calls\":["),
            "the later turn must still end the run"
        );
        assert!(
            first.contains("\"finish_reason\":\"tool_calls\"") && first.contains("marion_report"),
            "the earlier turn must still report"
        );
    }

    /// The opencode child's transcript after it has written the file but before it has reported.
    fn openai_after_edit() -> Value {
        let mut b = openai_first_turn();
        let messages = b["messages"].as_array_mut().unwrap();
        messages.push(json!({
            "role": "assistant", "content": null,
            "tool_calls": [{"id": EDIT_CALL_ID, "type": "function", "function": {
                "name": "write", "arguments": "{\"filePath\":\"src/x.txt\",\"content\":\"x\"}"}}],
        }));
        messages.push(json!({
            "role": "tool", "tool_call_id": EDIT_CALL_ID, "name": "write", "content": "ok",
        }));
        b
    }

    fn editing_script() -> Script {
        Script {
            openai_edit: Some(EditTurn {
                tool: "write".into(),
                args: json!({"filePath": "src/x.txt", "content": "x"}),
            }),
            ..Script::default()
        }
    }

    /// A scripted edit turns the child's two steps into three, and the write comes **first**: a
    /// report is the end of the child's run, so anything it wanted to be true of its worktree has
    /// to have happened already.
    #[test]
    fn a_scripted_edit_is_taken_before_the_report_and_only_once() {
        let s = editing_script();
        let first = s.respond(Wire::OpenAi, &openai_first_turn());
        assert!(
            first.contains("\"name\":\"write\"") && !first.contains("marion_report"),
            "turn one must be the write: {first}"
        );
        let second = s.respond(Wire::OpenAi, &openai_after_edit());
        assert!(
            second.contains("marion_report") && !second.contains("\"name\":\"write\""),
            "turn two must be the report, never a second write: {second}"
        );
        let third = s.respond(Wire::OpenAi, &openai_after_report());
        assert!(
            third.contains("\"finish_reason\":\"stop\""),
            "turn three must end the run: {third}"
        );
    }

    /// The same order-independence every other predicate in this module has: replayed backwards,
    /// each turn still gets its own step.
    #[test]
    fn the_edit_step_is_a_function_of_the_body_not_of_arrival_order() {
        let s = editing_script();
        let third = s.respond(Wire::OpenAi, &openai_after_report());
        let second = s.respond(Wire::OpenAi, &openai_after_edit());
        let first = s.respond(Wire::OpenAi, &openai_first_turn());
        assert!(third.contains("\"finish_reason\":\"stop\""));
        assert!(second.contains("marion_report"));
        assert!(first.contains("\"name\":\"write\""));
    }

    /// A transcript that shows the *report* already made must not be answered with the edit, even
    /// though the write is missing from it — otherwise a child whose write failed would be sent
    /// round the loop forever instead of finishing.
    #[test]
    fn a_reported_child_is_finished_even_if_its_edit_is_not_in_the_transcript() {
        let out = editing_script().respond(Wire::OpenAi, &openai_after_report());
        assert!(
            !out.contains("\"name\":\"write\""),
            "the run is over; re-issuing the write would never terminate: {out}"
        );
    }

    /// With no edit scripted, nothing about the two-step child changes — which is what every
    /// existing caller of this crate drives.
    #[test]
    fn a_script_with_no_edit_is_the_two_step_child_it_always_was() {
        assert!(Script::default().openai_edit.is_none());
        let out = Script::default().respond(Wire::OpenAi, &openai_first_turn());
        assert!(out.contains("marion_report"));
    }

    /// Three ids, three steps, no two of them equal: a child that saw its own edit id quoted back
    /// as the report's would read its script as one step further along than it is.
    #[test]
    fn the_edit_never_shares_a_call_id_with_any_other_step() {
        assert_ne!(EDIT_CALL_ID, REPORT_CALL_ID);
        assert_ne!(EDIT_CALL_ID, PATCH_CALL_ID);
        assert_ne!(EDIT_CALL_ID, ROOT_CALL_ID);
        assert_ne!(EDIT_TOOL_USE_ID, ROOT_TOOL_USE_ID);
    }

    // --- the same edit step on the other two wires ------------------------------------------------

    /// The gemini child's transcript after it has written the file but before it has reported.
    fn gemini_after_edit() -> Value {
        let mut b = gemini_turn(json!([{"functionCall": {"name": "write_file",
                                                         "args": {"file_path": "src/x.txt",
                                                                  "content": "x"}}}]));
        b["contents"].as_array_mut().unwrap().push(json!({
            "role": "user",
            "parts": [{"functionResponse": {"name": "write_file",
                                            "response": {"output": "ok"}}}]
        }));
        b
    }

    fn gemini_editing_script() -> Script {
        Script {
            gemini_edit: Some(EditTurn {
                tool: "write_file".into(),
                args: json!({"file_path": "src/x.txt", "content": "x"}),
            }),
            ..Script::default()
        }
    }

    /// The gemini child's three steps, and their order-independence, in the one shape the Chat
    /// Completions child already holds to.
    #[test]
    fn a_scripted_gemini_edit_is_taken_before_the_report_and_only_once() {
        let s = gemini_editing_script();
        let wire = Wire::Gemini { streaming: true };
        // Replayed backwards on purpose: a provider that counted turns would answer the finished
        // transcript with a second write.
        let third = s.respond(wire, &gemini_after_report());
        let second = s.respond(wire, &gemini_after_edit());
        let first = s.respond(wire, &gemini_first_turn());
        assert!(
            first.contains("write_file") && !first.contains("mcp_marion_report"),
            "turn one must be the write: {first}"
        );
        assert!(
            second.contains("mcp_marion_report") && !second.contains("write_file"),
            "turn two must be the report, never a second write: {second}"
        );
        assert!(
            !third.contains("write_file") && !third.contains("functionCall"),
            "turn three must end the run; re-issuing the write would never terminate: {third}"
        );
    }

    /// With no edit scripted, the gemini child is the two-step child every existing caller drives.
    #[test]
    fn a_gemini_script_with_no_edit_is_the_two_step_child_it_always_was() {
        assert!(Script::default().gemini_edit.is_none());
        let out = Script::default().respond(Wire::Gemini { streaming: true }, &gemini_first_turn());
        assert!(out.contains("mcp_marion_report"));
    }

    /// The Anthropic child's transcript after its write, and after its report. Built here rather
    /// than reused from [`after_spawn_returned`] because the tool names are the child's.
    fn anthropic_child_turn(extra: Vec<Value>) -> Value {
        let mut b = json!({
            "model": "claude",
            "tools": [{"name": "Write"}, {"name": "mcp__marion__report"}],
            "messages": [{"role": "user", "content": [{"type": "text", "text": "do the thing"}]}]
        });
        for m in extra {
            b["messages"].as_array_mut().unwrap().push(m);
        }
        b
    }

    fn anthropic_call_and_result(id: &str, name: &str) -> Vec<Value> {
        vec![
            json!({"role": "assistant",
                   "content": [{"type": "tool_use", "id": id, "name": name, "input": {}}]}),
            json!({"role": "user",
                   "content": [{"type": "tool_result", "tool_use_id": id, "content": "ok"}]}),
        ]
    }

    fn anthropic_editing_script() -> Script {
        Script {
            root_tool: "mcp__marion__report".into(),
            root_tool_input: json!({"narrative": "x"}),
            anthropic_edit: Some(EditTurn {
                tool: "Write".into(),
                args: json!({"file_path": "src/x.txt", "content": "x"}),
            }),
            ..Script::default()
        }
    }

    /// The Anthropic child's three steps. **This is the wire the coarse predicate cannot serve**:
    /// the write's own `tool_result` is in the transcript from turn two onward, so
    /// [`classify_root`] would answer `Finish` and the child would end its run having reported
    /// nothing — with `changed_paths` populated and the contract `Unreported`.
    #[test]
    fn a_scripted_anthropic_edit_is_taken_before_the_report_and_only_once() {
        let s = anthropic_editing_script();
        let after_edit = anthropic_child_turn(anthropic_call_and_result(EDIT_TOOL_USE_ID, "Write"));
        let mut done = anthropic_call_and_result(EDIT_TOOL_USE_ID, "Write");
        done.extend(anthropic_call_and_result(
            ROOT_TOOL_USE_ID,
            "mcp__marion__report",
        ));
        let after_report = anthropic_child_turn(done);
        // Backwards, for the reason every other classifier in this module is asserted backwards.
        let third = s.respond(Wire::Anthropic, &after_report);
        let second = s.respond(Wire::Anthropic, &after_edit);
        let first = s.respond(Wire::Anthropic, &anthropic_child_turn(vec![]));
        assert!(
            first.contains("\"name\":\"Write\"") && !first.contains("mcp__marion__report"),
            "turn one must be the write: {first}"
        );
        assert!(
            second.contains("mcp__marion__report") && !second.contains("\"name\":\"Write\""),
            "turn two must be the report — `classify_root` would have ended the run here, because \
             the write's own tool_result is already in the transcript: {second}"
        );
        assert!(
            third.contains("end_turn") && !third.contains("tool_use"),
            "turn three must end the run: {third}"
        );
    }

    /// **Some other tool's result is not this one's.** The distinction [`classify_root`] cannot
    /// draw: it ends the run on *any* `tool_result`, so a child that called anything at all before
    /// its write — 2.1.222 declares whatever `--tools` names, not only the write — would be sent
    /// straight past both scripted steps and report nothing.
    #[test]
    fn an_unrelated_tool_result_does_not_advance_the_anthropic_edit_script() {
        let body = anthropic_child_turn(anthropic_call_and_result("toolu_other_1", "Read"));
        assert_eq!(
            classify_root(&body),
            RootStep::Finish,
            "the coarse predicate is satisfied by this transcript, which is the whole point"
        );
        let out = anthropic_editing_script().respond(Wire::Anthropic, &body);
        assert!(
            out.contains("\"name\":\"Write\""),
            "the write has not happened yet, whatever else has: {out}"
        );
    }

    /// A transcript that shows the report already made must not be answered with the edit, even
    /// though the write is missing from it — the same non-termination the Chat Completions path
    /// guards against.
    #[test]
    fn a_reported_anthropic_child_is_finished_even_if_its_edit_is_not_in_the_transcript() {
        let after_report = anthropic_child_turn(anthropic_call_and_result(
            ROOT_TOOL_USE_ID,
            "mcp__marion__report",
        ));
        let out = anthropic_editing_script().respond(Wire::Anthropic, &after_report);
        assert!(
            !out.contains("\"name\":\"Write\""),
            "the run is over; re-issuing the write would never terminate: {out}"
        );
    }

    /// With no edit scripted, the Anthropic node keeps [`classify_root`]'s two steps exactly —
    /// which is what `m1_hop`'s root and every `harness_matrix` claude child drive.
    #[test]
    fn an_anthropic_script_with_no_edit_is_the_two_step_node_it_always_was() {
        assert!(Script::default().anthropic_edit.is_none());
        let s = Script::default();
        assert!(
            s.respond(Wire::Anthropic, &user_turn())
                .contains("mcp__marion__spawn")
        );
        assert!(
            s.respond(Wire::Anthropic, &after_spawn_returned())
                .contains("end_turn")
        );
    }

    /// `anthropic_called` reads *structure*, not text. The tool is named in the `tools`
    /// declaration and in the system instruction on every turn, so a substring scan would answer
    /// "already called" to turn one and nothing would ever be called at all.
    #[test]
    fn anthropic_called_ignores_the_tool_declaration_and_the_system_prompt() {
        let body = json!({
            "system": "you may call Write",
            "tools": [{"name": "Write"}],
            "messages": [{"role": "user", "content": [{"type": "text", "text": "please Write"}]}]
        });
        assert!(!anthropic_called(&body, "Write"));
        let called = anthropic_child_turn(anthropic_call_and_result(EDIT_TOOL_USE_ID, "Write"));
        assert!(anthropic_called(&called, "Write"));
        assert!(
            !anthropic_called(&called, "mcp__marion__report"),
            "one tool's call is not another's"
        );
    }

    #[test]
    fn each_wire_gets_its_own_spelling_of_the_same_report_tool() {
        // §5.4's per-harness-spelling rule, asserted as one statement: four wires, four names, no
        // translation anywhere between them.
        let s = Script::default();
        assert_eq!(s.gemini_report_tool, "mcp_marion_report");
        assert_eq!(s.openai_report_tool, "marion_report");
        let gemini_out = s.respond(Wire::Gemini { streaming: true }, &gemini_first_turn());
        let openai_out = s.respond(Wire::OpenAi, &openai_first_turn());
        assert!(!gemini_out.contains("mcp__marion__report"));
        assert!(!gemini_out.contains("marion_report\","));
        assert!(!openai_out.contains("mcp_marion_report"));
        assert!(
            !openai_out.contains("\"name\":\"report\""),
            "the unprefixed name is the MCP layer's, not this wire's"
        );
    }

    // --- two nodes on one wire -----------------------------------------------------------------

    const MARKER: &str = CODEX_ROOT_MARKER;

    fn responses_body(prompt: &str, items: Value) -> Value {
        let mut input = json!([{
            "type": "message", "role": "user",
            "content": [{"type": "input_text", "text": prompt}],
        }]);
        for it in items.as_array().unwrap() {
            input.as_array_mut().unwrap().push(it.clone());
        }
        json!({"model": "gpt-5.6-sol", "input": input})
    }

    /// The production break this catches is either admitting a different selector, routing the
    /// root to the child's report because its transcript quotes the child marker, or replaying a
    /// completed call because the provider remembered arrival order instead of reading the body.
    #[test]
    fn the_acp_claude_child_scenario_is_strict_finite_and_body_routed() {
        const SELECTOR: &str = "codex-root-acp-claude-child";
        const ROOT_MARKER: &str = "MARION-CANNED-ACP-CLAUDE-ROOT-7f41";
        const CHILD_MARKER: &str = "MARION-CANNED-ACP-CLAUDE-CHILD-7f41";
        const ROOT_CALL: &str = "call_acp_claude_root_00";
        const CHILD_CALL: &str = "toolu_acp_claude_child_00";

        let scenario = SELECTOR
            .parse::<Scenario>()
            .expect("the exact selector routes");
        assert_eq!(scenario.name(), SELECTOR);
        assert_eq!(
            Scenario::NAMES.as_slice(),
            &[
                CODEX_ROOT_CODEX_CHILD_SCENARIO,
                CODEX_ROOT_OPENCODE_CHILD_GEMINI_GRANDCHILD_SCENARIO,
                SELECTOR,
            ]
        );
        assert!("codex-root-acp-claude-child ".parse::<Scenario>().is_err());

        let registered = marion_core::agent_type::builtin("acp-claude")
            .expect("the scenario's canonical child type is registered");
        assert_eq!(registered.name, "acp-claude");
        assert_eq!(registered.harness, marion_core::harness::Harness::Acp);
        assert_eq!(registered.acp_agent.as_deref(), Some("claude-acp"));
        assert!(
            registered.tools.is_empty(),
            "`AgentType.tools` has zero harness-native availability entries; the ACP runtime still \
             receives the full Marion MCP catalog, while only exact `mcp__marion__report` is \
             launch-authorized and scripted"
        );

        let script = scenario.script();
        let root_node = &script.nodes[0];
        let spawn = &root_node.turns[0].args;
        assert_eq!(spawn["agent_type"], "acp-claude");
        assert_eq!(spawn["timeout_secs"], 90);
        assert!(
            spawn.get("model").is_none(),
            "the canned child has no model"
        );
        assert_eq!(
            spawn["acceptance_criteria"],
            json!(["the isolated Claude ACP child reports successful startup through marion"])
        );
        let child_task = spawn["prompt"].as_str().expect("spawn prompt is text");
        assert!(child_task.contains(CHILD_MARKER));
        assert!(!child_task.contains(ROOT_MARKER));

        let child_node = &script.nodes[1];
        assert_eq!(
            child_node.turns[0].args,
            json!({
                "narrative": "The isolated Claude ACP child started and is reporting through marion."
            })
        );

        let root_prompt = format!("{ROOT_MARKER}: delegate {CHILD_MARKER}");
        let completed_root = responses_body(
            &root_prompt,
            json!([
                {"type": "function_call", "call_id": ROOT_CALL, "name": "spawn",
                 "namespace": "mcp__marion", "arguments": "{}"},
                {"type": "function_call_output", "call_id": ROOT_CALL, "output": "ok"},
            ]),
        );
        let completed_child =
            anthropic_child_turn(anthropic_call_and_result(CHILD_CALL, "mcp__marion__report"));
        let mut completed_child = completed_child;
        completed_child["messages"][0]["content"][0]["text"] = Value::String(CHILD_MARKER.into());

        // Completed bodies deliberately arrive before their initial bodies. Both must terminate
        // without replaying their single call.
        let root_done = script.respond(Wire::Responses, &completed_root);
        let child_done = script.respond(Wire::Anthropic, &completed_child);
        assert!(root_done.contains("Delegation complete"), "{root_done}");
        assert!(!root_done.contains(ROOT_CALL) && !root_done.contains("\"name\":\"spawn\""));
        assert!(
            child_done.contains("\"stop_reason\":\"end_turn\""),
            "{child_done}"
        );
        assert!(!child_done.contains(CHILD_CALL) && !child_done.contains("\"type\":\"tool_use\""));

        let initial_root = responses_body(&root_prompt, json!([]));
        let root_call = script.respond(Wire::Responses, &initial_root);
        assert!(
            root_call.contains(ROOT_CALL) && root_call.contains("\"name\":\"spawn\""),
            "the root marker must win even though the body also carries the child marker: {root_call}"
        );
        assert!(!root_call.contains(CHILD_CALL));
        assert_eq!(
            root_call,
            script.respond(Wire::Responses, &initial_root),
            "the same root body must be idempotent"
        );

        let mut initial_child = anthropic_child_turn(vec![]);
        initial_child["messages"][0]["content"][0]["text"] = Value::String(CHILD_MARKER.into());
        let child_call = script.respond(Wire::Anthropic, &initial_child);
        assert!(
            child_call.contains(CHILD_CALL)
                && child_call.contains("\"name\":\"mcp__marion__report\""),
            "{child_call}"
        );
        assert!(!child_call.contains(ROOT_CALL) && !child_call.contains("\"name\":\"spawn\""));
        assert_eq!(
            child_call,
            script.respond(Wire::Anthropic, &initial_child),
            "the same child body must be idempotent"
        );

        let legacy = Script::default().respond(
            Wire::Responses,
            &responses_body("the absent selector keeps the default", json!([])),
        );
        assert!(legacy.contains(PATCH_CALL_ID) && legacy.contains("apply_patch"));
        assert!(!legacy.contains(ROOT_CALL) && !legacy.contains(CHILD_CALL));
    }

    /// One finite conversation drives all three depths. Replaying the completed bodies before the
    /// earlier bodies is the regression: mutable turn counters would answer at least one of them
    /// with the wrong call, while marker precedence keeps the root from taking its child's script.
    #[test]
    fn recursive_scenario_is_order_independent_across_all_three_nodes() {
        let scenario = Scenario::CodexRootOpenCodeChildGeminiGrandchild;
        assert_eq!(
            CODEX_ROOT_OPENCODE_CHILD_GEMINI_GRANDCHILD_SCENARIO.parse(),
            Ok(scenario)
        );
        assert_eq!(
            scenario.name(),
            CODEX_ROOT_OPENCODE_CHILD_GEMINI_GRANDCHILD_SCENARIO
        );
        let script = scenario.script();

        let child_agent_type = script.nodes[0].turns[0].args["agent_type"]
            .as_str()
            .expect("the root spawn names a child type");
        let registered = marion_core::agent_type::builtin(child_agent_type)
            .expect("the recursive child type must be reachable through the production registry");
        assert_eq!(registered.name, "opencode");
        assert_eq!(registered.harness, marion_core::harness::Harness::OpenCode);

        let root_prompt = format!(
            "{CODEX_OPENCODE_GEMINI_ROOT_MARKER}: delegate {CODEX_OPENCODE_GEMINI_CHILD_MARKER}"
        );
        let root = script.respond(Wire::Responses, &responses_body(&root_prompt, json!([])));
        assert!(
            root.contains("call_recursive_root_00")
                && root.contains("\"name\":\"spawn\"")
                && root.contains("\\\"agent_type\\\":\\\"opencode\\\""),
            "the first matching node must be the root even though its request carries the child marker: {root}"
        );
        assert!(!root.contains("\"name\":\"write\""), "{root}");

        let openai_body = |completed: &[(&str, &str)]| {
            let mut messages = vec![json!({
                "role": "user",
                "content": format!(
                    "{CODEX_OPENCODE_GEMINI_CHILD_MARKER}: delegate {CODEX_OPENCODE_GEMINI_GRANDCHILD_MARKER}"
                ),
            })];
            for (id, name) in completed {
                messages.push(json!({
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{"id": id, "type": "function", "function": {
                        "name": name, "arguments": "{}"
                    }}],
                }));
                messages.push(json!({
                    "role": "tool", "tool_call_id": id, "name": name, "content": "ok",
                }));
            }
            json!({
                "model": "opencode",
                "messages": messages,
                "tools": [
                    {"type": "function", "function": {"name": "write"}},
                    {"type": "function", "function": {"name": "marion_spawn"}},
                    {"type": "function", "function": {"name": "marion_report"}},
                ],
            })
        };
        let openai_calls = [
            ("call_recursive_opencode_00", "write"),
            ("call_recursive_opencode_01", "marion_spawn"),
            ("call_recursive_opencode_02", "marion_report"),
        ];
        let openai_done = script.respond(Wire::OpenAi, &openai_body(&openai_calls));
        let openai_report = script.respond(Wire::OpenAi, &openai_body(&openai_calls[..2]));
        let openai_spawn = script.respond(Wire::OpenAi, &openai_body(&openai_calls[..1]));
        let openai_write = script.respond(Wire::OpenAi, &openai_body(&[]));
        assert!(
            openai_write.contains("\"name\":\"write\""),
            "{openai_write}"
        );
        assert!(
            openai_spawn.contains("\"name\":\"marion_spawn\"")
                && openai_spawn.contains("gemini-impl"),
            "{openai_spawn}"
        );
        assert!(
            openai_report.contains("\"name\":\"marion_report\""),
            "{openai_report}"
        );
        assert!(
            openai_done.contains("\"finish_reason\":\"stop\"")
                && !openai_done.contains("tool_calls\":["),
            "{openai_done}"
        );
        assert_eq!(
            openai_spawn,
            script.respond(Wire::OpenAi, &openai_body(&openai_calls[..1])),
            "replaying a request must be idempotent"
        );

        let gemini_body = |completed: &[&str]| {
            let mut contents = vec![json!({
                "role": "user",
                "parts": [{"text": CODEX_OPENCODE_GEMINI_GRANDCHILD_MARKER}],
            })];
            for name in completed {
                contents.push(json!({
                    "role": "model", "parts": [{"functionCall": {"name": name, "args": {}}}],
                }));
                contents.push(json!({
                    "role": "user", "parts": [{"functionResponse": {
                        "name": name, "response": {"output": "ok"}
                    }}],
                }));
            }
            json!({
                "contents": contents,
                "tools": [{"functionDeclarations": [
                    {"name": "write_file"}, {"name": "mcp_marion_report"}
                ]}],
            })
        };
        let gemini_done = script.respond(
            Wire::Gemini { streaming: true },
            &gemini_body(&["write_file", "mcp_marion_report"]),
        );
        let gemini_report = script.respond(
            Wire::Gemini { streaming: true },
            &gemini_body(&["write_file"]),
        );
        let gemini_write = script.respond(Wire::Gemini { streaming: true }, &gemini_body(&[]));
        assert!(
            gemini_write.contains("write_file") && !gemini_write.contains("mcp_marion_report"),
            "{gemini_write}"
        );
        assert!(
            gemini_report.contains("mcp_marion_report") && !gemini_report.contains("write_file"),
            "{gemini_report}"
        );
        assert!(
            !gemini_done.contains("functionCall") && gemini_done.contains("Reported"),
            "{gemini_done}"
        );
        assert_eq!(
            gemini_report,
            script.respond(
                Wire::Gemini { streaming: true },
                &gemini_body(&["write_file"]),
            ),
            "Gemini replay must also be idempotent"
        );
    }

    /// **The same-wire cell, as a unit test.** A codex root's delegate turn and a codex child's
    /// patch turn are both `Responses` requests with an empty transcript; without a role
    /// discriminator the provider answers both with the child's `apply_patch`, and the root edits
    /// the operator's repository instead of delegating.
    #[test]
    fn a_root_and_a_child_on_one_wire_are_told_apart_by_whose_task_the_request_carries() {
        let s = Scenario::CodexRootCodexChild.script();
        let root = s.respond(
            Wire::Responses,
            &responses_body(&format!("{CODEX_ROOT_MARKER}: delegate this"), json!([])),
        );
        assert!(root.contains("\"name\":\"spawn\""), "{root}");
        assert!(!root.contains("apply_patch"), "a root has nothing to patch");

        let child = s.respond(
            Wire::Responses,
            &responses_body("add the marker file under src/", json!([])),
        );
        assert_eq!(
            child,
            Script::default().respond(
                Wire::Responses,
                &responses_body("add the marker file under src/", json!([]))
            ),
            "the selected scenario reuses the legacy child byte-for-byte"
        );
        assert!(!child.contains("\"name\":\"spawn\""));
    }

    /// The child's *whole run* happens inside the root's `spawn` call, so the two conversations are
    /// interleaved on one wire by construction. Replaying every turn backwards must change nothing.
    #[test]
    fn role_and_step_are_both_functions_of_the_body_not_of_arrival_order() {
        let s = Scenario::CodexRootCodexChild.script();
        let root_first = format!("{CODEX_ROOT_MARKER}: delegate this");
        let root_second = responses_body(
            &root_first,
            json!([{"type": "function_call", "call_id": ROOT_CALL_ID, "name": "spawn"}]),
        );
        let child_second = responses_body(
            "add the marker file under src/",
            json!([{"type": "custom_tool_call", "call_id": PATCH_CALL_ID, "name": "exec"}]),
        );
        // Deliberately last-to-first.
        let a = s.respond(Wire::Responses, &child_second);
        let b = s.respond(Wire::Responses, &root_second);
        let c = s.respond(
            Wire::Responses,
            &responses_body("add the marker", json!([])),
        );
        let d = s.respond(Wire::Responses, &responses_body(&root_first, json!([])));
        assert!(a.contains("\"name\":\"report\""), "child step two: {a}");
        assert!(b.contains("M1 hop done"), "root step two: {b}");
        assert!(c.contains("apply_patch"), "child step one: {c}");
        assert!(d.contains("\"name\":\"spawn\""), "root step one: {d}");
    }

    /// The root's transcript carries the *child's* prompt too — inside the `spawn` arguments — so
    /// the marker has to live on the root's side of that asymmetry. Asserted, not assumed.
    #[test]
    fn a_root_transcript_quoting_the_childs_prompt_is_still_the_roots() {
        let s = Scenario::CodexRootCodexChild.script();
        let body = responses_body(
            &format!("{CODEX_ROOT_MARKER}: delegate 'add the marker file under src/' to a child"),
            json!([]),
        );
        assert!(
            s.respond(Wire::Responses, &body)
                .contains("\"name\":\"spawn\"")
        );
    }

    /// A root's call id and a child's must differ: in a same-harness cell each node would otherwise
    /// see the other's id quoted back and read its own script as finished.
    #[test]
    fn the_two_nodes_never_share_a_call_id() {
        assert_ne!(ROOT_CALL_ID, REPORT_CALL_ID);
        assert_ne!(ROOT_CALL_ID, PATCH_CALL_ID);
    }

    #[test]
    fn packaged_scenario_names_parse_strictly() {
        assert_eq!(
            CODEX_ROOT_CODEX_CHILD_SCENARIO.parse(),
            Ok(Scenario::CodexRootCodexChild)
        );
        assert_eq!(
            Scenario::CodexRootCodexChild.name(),
            CODEX_ROOT_CODEX_CHILD_SCENARIO
        );
        for invalid in ["", " ", "Codex-root-codex-child", "unknown"] {
            let error = invalid.parse::<Scenario>().expect_err("strict refusal");
            assert!(error.contains(&format!("unknown scenario {invalid:?}")));
            assert!(error.contains(CODEX_ROOT_CODEX_CHILD_SCENARIO));
        }
    }

    /// Neither auxiliary request belongs to a node, so neither may be routed by role — even when it
    /// quotes the root's prompt back, which the title request does.
    #[test]
    fn the_auxiliary_requests_are_answered_before_anything_asks_whose_turn_it_is() {
        let s = Script {
            root: Some(RootScript {
                marker: MARKER.into(),
                turn: RootTurn {
                    tool: "mcp__marion__spawn".into(),
                    args: json!({}),
                    final_text: "done".into(),
                },
            }),
            ..Script::default()
        };
        let title = json!({
            "model": "claude", "tools": [],
            "messages": [{"role": "user", "content": [{"type": "text", "text": MARKER}]}],
            "output_config": {"format": {"type": "json_schema"}},
        });
        let out = s.respond(Wire::Anthropic, &title);
        assert!(out.contains("marion m1"), "{out}");
        assert!(!out.contains("mcp__marion__spawn"));

        let probe = json!({
            "contents": [{"role": "user", "parts": [{"text": MARKER}]}],
            "generationConfig": {"responseMimeType": "application/json"},
        });
        let out = s.respond(Wire::Gemini { streaming: false }, &probe);
        assert!(out.contains("model_choice"), "{out}");
        assert!(!out.contains("functionCall"));
    }

    /// The root's two-step machine, on each of the four wires, in its own spelling — and nothing
    /// translates between them.
    #[test]
    fn a_root_delegates_then_stops_on_every_wire() {
        for (wire, tool, first, second) in [
            (
                Wire::Anthropic,
                "mcp__marion__spawn",
                json!({"model": "c", "tools": [{"name": "t", "input_schema": {}}],
                       "messages": [{"role": "user",
                                     "content": [{"type": "text", "text": MARKER}]}]}),
                json!({"model": "c", "tools": [{"name": "t", "input_schema": {}}],
                       "messages": [{"role": "user",
                                     "content": [{"type": "text", "text": MARKER}]},
                                    {"role": "user",
                                     "content": [{"type": "tool_result",
                                                  "tool_use_id": ROOT_TOOL_USE_ID}]}]}),
            ),
            (
                Wire::Responses,
                "spawn",
                responses_body(MARKER, json!([])),
                responses_body(
                    MARKER,
                    json!([{"type": "mcp_tool_call", "server": "marion", "tool": "spawn"}]),
                ),
            ),
            (
                Wire::Gemini { streaming: true },
                "mcp_marion_spawn",
                json!({"contents": [{"role": "user", "parts": [{"text": MARKER}]}],
                       "tools": [{"functionDeclarations": [{"name": "mcp_marion_spawn"}]}]}),
                json!({"contents": [{"role": "user", "parts": [{"text": MARKER}]},
                                    {"role": "user", "parts": [{"functionResponse":
                                        {"name": "mcp_marion_spawn", "response": {}}}]}],
                       "tools": [{"functionDeclarations": [{"name": "mcp_marion_spawn"}]}]}),
            ),
            (
                Wire::OpenAi,
                "marion_spawn",
                json!({"model": "m",
                       "tools": [{"type": "function", "function": {"name": "marion_spawn"}}],
                       "messages": [{"role": "user", "content": MARKER}]}),
                json!({"model": "m",
                       "tools": [{"type": "function", "function": {"name": "marion_spawn"}}],
                       "messages": [{"role": "user", "content": MARKER},
                                    {"role": "tool", "tool_call_id": ROOT_CALL_ID,
                                     "name": "marion_spawn", "content": "{}"}]}),
            ),
        ] {
            let s = Script {
                root: Some(RootScript {
                    marker: MARKER.into(),
                    turn: RootTurn {
                        tool: tool.into(),
                        args: json!({"agent_type": "codex-impl"}),
                        final_text: "delegated and done".into(),
                    },
                }),
                ..Script::default()
            };
            let one = s.respond(wire, &first);
            assert!(
                one.contains(tool),
                "{}: turn one must delegate: {one}",
                wire_name(wire)
            );
            let two = s.respond(wire, &second);
            assert!(
                two.contains("delegated and done"),
                "{}: turn two must stop: {two}",
                wire_name(wire)
            );
        }
    }

    /// With no root scripted, nothing changes: the default `Script` is exactly what `m1_hop` and
    /// `harness_matrix` drive, and it answers every wire as one node's.
    #[test]
    fn a_script_with_no_root_is_the_one_node_script_it_always_was() {
        assert!(Script::default().root.is_none());
        let s = Script::default();
        assert!(
            s.respond(Wire::Responses, &child_input(json!([])))
                .contains("apply_patch")
        );
    }

    #[test]
    fn retargeting_the_tool_name_retargets_both_the_call_and_the_step_predicate() {
        // Data, not constants: an operator who renames the MCP server alias must not have to
        // patch this crate, and the classifier must follow the emitter.
        let s = Script {
            gemini_report_tool: "mcp_other_report".into(),
            openai_report_tool: "other_report".into(),
            ..Script::default()
        };
        assert!(
            s.respond(Wire::Gemini { streaming: true }, &gemini_first_turn())
                .contains("mcp_other_report")
        );
        assert_eq!(
            classify_gemini_step(&gemini_after_report(), &s.gemini_report_tool),
            GeminiStep::Report,
            "a transcript naming the *old* tool is no longer evidence"
        );
        assert!(
            s.respond(Wire::OpenAi, &openai_first_turn())
                .contains("other_report")
        );
        assert_eq!(
            classify_openai_step(&openai_after_report(), &s.openai_report_tool),
            OpenAiStep::Report
        );
    }

    // ---- NodeScript: the multi-call shape fan-in needs. -------------------------------------

    const FAN_ROOT: &str = "MARION-TEST-ROOT-9c1e";
    const FAN_A: &str = "MARION-TEST-A-9c1e";

    fn fan_root_script() -> NodeScript {
        NodeScript {
            marker: FAN_ROOT.into(),
            call_prefix: "call_test_root".into(),
            turns: vec![
                ScriptedCall::new("spawn", json!({"prompt": FAN_A, "background": true})),
                ScriptedCall::new("wait", json!({"task_id": {HANDLE_KEY: 0}})),
            ],
            final_text: "collected".into(),
        }
    }

    /// A `responses` transcript after `input_items` have come back.
    fn fan_body(items: Vec<Value>) -> Value {
        let mut input = vec![json!({"role": "user", "content": [{"text": FAN_ROOT}]})];
        input.extend(items);
        json!({"input": input, "tools": [{"name": "spawn"}]})
    }

    /// The exact nesting codex uses: the MCP result arrives as one `output` **string** that itself
    /// contains the JSON block list, so the announcement's quotes are escaped one level.
    fn codex_output_echo(call_id: &str, text: &str) -> Value {
        let blocks = json!([{"type": "text", "text": text}]);
        json!({
            "type": "function_call_output",
            "call_id": call_id,
            "output": format!("Wall time: 1.0 seconds\nOutput:\n{blocks}"),
        })
    }

    #[test]
    fn a_node_script_advances_one_turn_per_id_already_in_the_transcript() {
        let n = fan_root_script();
        let first = fan_body(vec![]);
        let out = n.respond(Wire::Responses, &first);
        assert!(out.contains(&n.call_id(0)), "{out}");
        assert!(out.contains("spawn"), "{out}");
        assert!(!out.contains("collected"));

        let second = fan_body(vec![codex_output_echo(
            &n.call_id(0),
            "marion: the claude-impl child is running in the background — call `wait` \
             with task_id \"019fe083-7310-7aef-8fa9-a9e2881d0640\"",
        )]);
        let out = n.respond(Wire::Responses, &second);
        assert!(out.contains(&n.call_id(1)), "{out}");
        assert!(out.contains("wait"), "{out}");
        assert!(
            out.contains("019fe083-7310-7aef-8fa9-a9e2881d0640"),
            "the placeholder must resolve to the handle the transcript announced: {out}"
        );

        let third = fan_body(vec![
            codex_output_echo(&n.call_id(0), "call `wait` with task_id \"aaa-0\""),
            codex_output_echo(&n.call_id(1), "{\"task_id\": \"aaa-0\"}"),
        ]);
        let out = n.respond(Wire::Responses, &third);
        assert!(out.contains("collected"), "{out}");
    }

    /// The discriminator a fan-in `wait` rests on. Without it the second `wait` resolves to the id
    /// of the child whose contract has *already* come back, and the run collects one child twice.
    #[test]
    fn a_handle_is_read_from_the_announcement_and_never_from_a_returned_contract() {
        let body = fan_body(vec![
            codex_output_echo("x", "{\"task_id\": \"contract-of-a\", \"completion\": {}}"),
            codex_output_echo("y", "call `wait` with task_id \"handle-of-b\""),
        ]);
        assert_eq!(handles_in(&body), vec!["handle-of-b".to_string()]);
    }

    #[test]
    fn handles_are_ordered_by_first_mention_and_never_repeated() {
        let body = fan_body(vec![
            codex_output_echo("x", "with task_id \"first\""),
            codex_output_echo("y", "with task_id \"second\""),
            codex_output_echo("z", "with task_id \"first\" again"),
        ]);
        assert_eq!(handles_in(&body), vec!["first", "second"]);
        assert_eq!(
            resolve_handles(&json!({"task_id": {HANDLE_KEY: 1}}), &body),
            json!({"task_id": "second"})
        );
    }

    /// An id the transcript never announced is named in the arguments rather than dropped, so the
    /// run fails saying which handle was missing instead of waiting on some other child.
    #[test]
    fn an_unresolvable_handle_names_itself_rather_than_vanishing() {
        let body = fan_body(vec![]);
        assert_eq!(
            resolve_handles(&json!({"task_id": {HANDLE_KEY: 3}}), &body),
            json!({"task_id": "<no handle 3 in this transcript>"})
        );
    }

    /// The overlap rule: a root's transcript carries its children's task text, so a root listed
    /// after its children would be answered with a child's script.
    #[test]
    fn the_first_matching_node_wins_which_is_why_a_root_is_listed_first() {
        let child = NodeScript {
            marker: FAN_A.into(),
            call_prefix: "call_test_a".into(),
            turns: vec![ScriptedCall::new("Write", json!({}))],
            final_text: "child done".into(),
        };
        let s = Script {
            nodes: vec![fan_root_script(), child.clone()],
            ..Script::default()
        };
        // The root's own first turn: its body carries FAN_A inside the spawn arguments it is about
        // to send, and FAN_ROOT in its prompt.
        let root_body = fan_body(vec![json!({"content": [{"text": FAN_A}]})]);
        let out = s.respond(Wire::Responses, &root_body);
        assert!(out.contains("call_test_root"), "{out}");

        let swapped = Script {
            nodes: vec![child, fan_root_script()],
            ..Script::default()
        };
        assert!(
            swapped
                .respond(Wire::Responses, &root_body)
                .contains("call_test_a"),
            "the negative control: order is what resolves the overlap, so reversing it really does \
             hand the root the child's script"
        );
    }

    /// `nodes` is consulted first, but only for a body it can name.
    #[test]
    fn a_body_carrying_no_node_marker_still_reaches_the_two_step_scripts() {
        let s = Script {
            nodes: vec![fan_root_script()],
            ..Script::default()
        };
        let plain_child = json!({"input": [{"content": [{"text": "no marker here"}]}]});
        let out = s.respond(Wire::Responses, &plain_child);
        assert!(out.contains("apply_patch"), "{out}");
    }

    /// Gemini carries no caller-chosen call id, so a multi-call script there is refused in words
    /// rather than answered with a turn that could never be recognised as taken.
    #[test]
    fn the_gemini_wire_is_told_it_has_no_multi_call_script_rather_than_given_one() {
        let n = fan_root_script();
        let body = json!({
            "contents": [{"role": "user", "parts": [{"text": FAN_ROOT}]}],
            "tools": [{"functionDeclarations": [{"name": "spawn"}]}],
        });
        let out = n.respond(Wire::Gemini { streaming: true }, &body);
        assert!(out.contains("no multi-call script"), "{out}");
        assert!(
            !out.contains("\"functionCall\""),
            "a refusal, not a turn the wire would take: {out}"
        );
    }
}
