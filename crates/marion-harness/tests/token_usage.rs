//! Every harness's token usage, read through the one public seam a supervisor would call —
//! `adapter_for_type(..).usage(frames)` — over the streams the harnesses were measured emitting.
//!
//! The expected values are transcribed from the committed fixtures, not computed from them: a
//! reader that followed the wrong pointer would compute the same wrong number the test did.

use marion_core::{Harness, TokenUsage};
use marion_harness::adapter::{adapter_for, adapter_for_type};
use marion_harness::json_frames;

macro_rules! fixture {
    ($path:literal) => {
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/",
            $path
        ))
    };
}

fn tokens(input: u64, output: u64, cache_read: u64, cache_write: u64) -> TokenUsage {
    TokenUsage {
        input,
        output,
        cache_read,
        cache_write,
        reasoning: None,
    }
}

/// `u` with a reasoning split of `r`, for a row that states one.
fn reasoning(u: TokenUsage, r: u64) -> TokenUsage {
    TokenUsage {
        reasoning: Some(r),
        ..u
    }
}

fn usage_of(h: Harness, acp_agent: Option<&str>, stdout: &str) -> Option<TokenUsage> {
    adapter_for_type(h, acp_agent)
        .expect("a registered adapter")
        .usage(&json_frames(stdout))
}

/// `opencode run --format json`'s `step_finish`, verbatim from `s13/README.md`.
const OPENCODE_STEP_FINISH: &str = r#"{"type":"step_finish","timestamp":"<TS>","sessionID":"<SESSION-1>","part":{"reason":"stop","type":"step-finish","tokens":{"input":0,"output":0,"reasoning":0,"cache":{"write":0,"read":0}},"cost":0}}"#;

/// codex's exec capture, through the exec row it kept (`codex::EXEC`): `turn.completed` counts
/// cache reads inside `input_tokens`, 14997 of which 11008 cached.
#[test]
fn codexs_exec_row_reads_its_usage_from_its_own_capture() {
    let rule = marion_harness::codex::EXEC
        .stream
        .and_then(|g| g.usage.as_ref())
        .expect("the exec row reads usage");
    assert_eq!(
        marion_harness::grammar::usage(rule, &json_frames(fixture!("s4/codex/stream-none.jsonl"))),
        Some(reasoning(tokens(3989, 5, 11008, 0), 0))
    );
}

#[test]
fn each_harness_reads_its_usage_from_the_stream_it_was_measured_emitting() {
    let p4 = marion_testsupport::app_server_capture("p4-items.jsonl");
    let cases: &[(&str, Harness, &str, Option<TokenUsage>)] = &[
        // app-server's `thread/tokenUsage/updated` is the thread's running total; the last one in
        // S36 P4 is 1500 input of which 100 cached, 73 output of which 10 reasoning.
        (
            "codex S36 p4",
            Harness::Codex,
            &p4,
            Some(reasoning(tokens(1400, 73, 100, 0), 10)),
        ),
        // agy's `thinking_tokens` is part of `output_tokens`: 86 of 146, `total_tokens` 9456.
        (
            "antigravity s32",
            Harness::Antigravity,
            fixture!("s32/report-answered.stream.jsonl"),
            Some(reasoning(tokens(9310, 146, 20328, 0), 86)),
        ),
        (
            "claude-code s4",
            Harness::ClaudeCode,
            fixture!("s4/claude-code/stream-none.jsonl"),
            Some(tokens(13375, 21, 0, 0)),
        ),
        // A canned provider reports zeros; that is a report of zero, not an absence.
        (
            "qwen s25",
            Harness::Qwen,
            fixture!("s25/qwen-write-then-report.stdout.jsonl"),
            Some(TokenUsage::default()),
        ),
        (
            "goose s26",
            Harness::Goose,
            fixture!("s26/goose-report.stdout.jsonl"),
            Some(tokens(20, 10, 0, 0)),
        ),
        // One unit per assistant message, summed: the call, then the closing words.
        (
            "pi s34",
            Harness::Pi,
            fixture!("s34-pi/pi-report.stdout.jsonl"),
            Some(tokens(22, 14, 0, 0)),
        ),
        (
            "cline s27",
            Harness::Cline,
            fixture!("s27/cline-report-ok.stdout.jsonl"),
            Some(TokenUsage::default()),
        ),
        // copilot's `result.usage` counts premium requests and durations, never tokens.
        (
            "copilot s24",
            Harness::Copilot,
            fixture!("s24/copilot-write-then-report.stdout.jsonl"),
            None,
        ),
        (
            "opencode s13",
            Harness::OpenCode,
            OPENCODE_STEP_FINISH,
            Some(reasoning(TokenUsage::default(), 0)),
        ),
    ];
    for (name, h, stdout, want) in cases {
        assert_eq!(usage_of(*h, None, stdout), *want, "{name}");
    }
}

/// **opencode 1.18.32's `step_finish`, measured non-zero** (`s36-opencode-parity/`): the provider
/// answered one text turn with `prompt_tokens` 1000 (300 of them `cached_tokens`) and
/// `completion_tokens` 50 (7 of them `reasoning_tokens`), and opencode split both — `input` 700,
/// `cache.read` 300, `output` 43, `reasoning` 7, `total` 1050. So its `input` excludes the cache
/// reads and its `output` excludes the reasoning, and marion's record counts every generated token
/// in `output`, as codex's and claude's counters already do: the four counters sum to the
/// harness's own `total`.
#[test]
fn opencodes_measured_step_finish_counts_reasoning_as_output_and_sums_to_its_own_total() {
    let stdout = fixture!("s36-opencode-parity/run-usage.stdout.jsonl");
    let usage = usage_of(Harness::OpenCode, None, stdout).expect("a step_finish was read");
    assert_eq!(usage, reasoning(tokens(700, 50, 300, 0), 7));
    let reported_total = json_frames(stdout)
        .iter()
        .find_map(|f| f.pointer("/part/tokens/total").and_then(|t| t.as_u64()))
        .expect("the measured step_finish carries opencode's own total");
    assert_eq!(usage.total(), reported_total);
}

#[test]
fn a_stream_that_never_reached_its_usage_frame_reports_no_usage() {
    // The first frame of each measured stream alone: the run was killed before it said anything
    // about spend, and zero would be a claim it did not make.
    for h in Harness::ALL.into_iter().filter(|h| *h != Harness::Acp) {
        let init = r#"{"type":"system","subtype":"init","session_id":"s"}"#;
        assert_eq!(usage_of(h, None, init), None, "{h}");
    }
}

#[test]
fn per_step_harnesses_sum_their_steps_and_whole_run_harnesses_take_the_last_total() {
    // opencode emits one `step_finish` per model step, in the README's shape.
    let steps = [
        r#"{"type":"step_finish","sessionID":"s","part":{"tokens":{"input":100,"output":7,"reasoning":0,"cache":{"write":50,"read":0}}}}"#,
        r#"{"type":"step_finish","sessionID":"s","part":{"tokens":{"input":20,"output":3,"reasoning":0,"cache":{"write":0,"read":150}}}}"#,
    ]
    .join("\n");
    assert_eq!(
        usage_of(Harness::OpenCode, None, &steps),
        Some(reasoning(tokens(120, 10, 150, 50), 0))
    );
    // goose's `complete` is a whole-run total: a second one supersedes the first.
    let completes = [
        r#"{"type":"complete","total_tokens":30,"input_tokens":20,"output_tokens":10,"cache_read_input_tokens":0,"cache_write_input_tokens":0}"#,
        r#"{"type":"complete","total_tokens":60,"input_tokens":40,"output_tokens":20,"cache_read_input_tokens":0,"cache_write_input_tokens":0}"#,
    ]
    .join("\n");
    assert_eq!(
        usage_of(Harness::Goose, None, &completes),
        Some(tokens(40, 20, 0, 0))
    );
}

/// The harnesses whose stream grammar reads no usage, each with why. A row leaves this list by
/// gaining a rule, never by being deleted from it silently.
const NO_USAGE: &[(Harness, &str)] = &[(
    Harness::Copilot,
    "`-p --output-format json`'s result.usage carries premium requests and durations, no tokens (s24)",
)];

#[test]
fn every_stream_grammar_states_where_its_usage_is_or_why_it_has_none() {
    for h in Harness::ALL {
        let adapter = adapter_for(h).expect("a registered adapter");
        let Some(g) = adapter.spec().stream else {
            continue;
        };
        let exempt = NO_USAGE.iter().find(|(x, _)| *x == h);
        match (&g.usage, exempt) {
            (Some(_), None) => {}
            (None, Some((_, why))) => assert!(!why.trim().is_empty(), "{h}"),
            (Some(_), Some(_)) => panic!("{h} reads usage and is still listed as having none"),
            (None, None) => panic!("{h} has a stream grammar that states nothing about usage"),
        }
    }
}

#[test]
fn every_acp_agent_reads_its_usage_from_the_protocols_prompt_response() {
    // ACP's `session/prompt` response carries `result.usage` in the protocol's own shape, the same
    // for every agent; each transcript's `totalTokens` is the four counters' sum, so `inputTokens`
    // excludes the cache. The `usage_update` notifications around it are context occupancy, not
    // spend, and must not be read. opencode and codex-acp state how their `thoughtTokens` relate to
    // `outputTokens`, so their readings carry a reasoning count — zero in these captures.
    let cases: &[(&str, Option<&str>, &str, TokenUsage)] = &[
        (
            "opencode acp s21",
            Some("opencode"),
            fixture!("s21/opencode-acp-session.jsonl"),
            reasoning(tokens(113, 4, 14464, 0), 0),
        ),
        (
            "claude-agent-acp s22",
            Some("claude-acp"),
            fixture!("s22/claude-agent-acp-session.jsonl"),
            tokens(6, 139, 82749, 19170),
        ),
        (
            "codex-acp s22",
            Some("codex-acp"),
            fixture!("s22/codex-acp-session.jsonl"),
            reasoning(tokens(905, 4, 28416, 0), 0),
        ),
        (
            "opencode acp canned s23",
            Some("opencode"),
            fixture!("s23/opencode-acp-canned-session.jsonl"),
            reasoning(TokenUsage::default(), 0),
        ),
        // An agent marion has no refinement row for is read by the protocol alone.
        (
            "generic agent over s22",
            Some("some-agent --acp"),
            fixture!("s22/claude-agent-acp-session.jsonl"),
            tokens(6, 139, 82749, 19170),
        ),
    ];
    for (name, agent, stdout, want) in cases {
        assert_eq!(
            usage_of(Harness::Acp, *agent, stdout),
            Some(*want),
            "{name}"
        );
    }
    // The protocol row, bound to no agent, reads the same shape.
    let unbound = adapter_for(Harness::Acp).expect("the protocol row");
    assert_eq!(
        unbound.usage(&json_frames(fixture!("s21/opencode-acp-session.jsonl"))),
        Some(tokens(113, 4, 14464, 0))
    );
}

/// The frames an ACP agent sent, out of a probe's `{"dir", "m"}` transcript.
fn acp_inbound(transcript: &str) -> String {
    transcript
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v["dir"] == "in")
        .map(|v| v["m"].to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

/// s36: `opencode acp` answered a prompt the provider stub billed as 1000 prompt tokens (300
/// cached) and 50 completion tokens (7 reasoning) with `inputTokens` 700, `outputTokens` 43,
/// `thoughtTokens` 7, `cachedReadTokens` 300 and `totalTokens` 1050 — the thoughts **beside** the
/// output — while codex-acp's `outputTokens` already holds them (s22's `_meta.quota` states codex's
/// own `outputTokens` and `reasoningOutputTokens` beside the protocol's). Each is read so that
/// `output` counts every generated token and `reasoning` how many of them were thoughts.
#[test]
fn an_acp_agents_thought_tokens_are_counted_once_as_output_and_stated_as_reasoning() {
    let s36 = acp_inbound(fixture!(
        "s36-opencode-parity/mcp-acp-ready-8s/acp-client.jsonl"
    ));
    let opencode = usage_of(Harness::Acp, Some("opencode"), &s36).expect("a usage unit");
    assert_eq!(opencode, reasoning(tokens(700, 50, 300, 0), 7));
    assert_eq!(
        opencode.input + opencode.output + opencode.cache_read + opencode.cache_write,
        1050,
        "the counters sum to the agent's own totalTokens"
    );
    // The same frame under the within rule: the thoughts are already part of the output.
    assert_eq!(
        usage_of(Harness::Acp, Some("codex-acp"), &s36),
        Some(reasoning(tokens(700, 43, 300, 0), 7))
    );
    // A thought count larger than the output it is part of is capped at the output.
    let overcount = r#"{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn","usage":{"inputTokens":1,"outputTokens":3,"thoughtTokens":9}}}"#;
    assert_eq!(
        usage_of(Harness::Acp, Some("codex-acp"), overcount),
        Some(reasoning(tokens(1, 3, 0, 0), 3))
    );
    // An agent with no measured split says nothing about reasoning, and reads output as sent.
    assert_eq!(
        usage_of(Harness::Acp, Some("some-agent --acp"), &s36),
        Some(tokens(700, 43, 300, 0))
    );
}

/// Every ACP row's reasoning split is one a usage rule states, so no measured split is silently
/// read under the protocol's rule instead; and a row that reports no usage is read under none.
#[test]
fn every_acp_rows_reasoning_split_is_one_a_usage_rule_states() {
    for agent in marion_harness::acp::AGENTS {
        match marion_harness::acp::Binding::refined(agent).usage() {
            Some(rule) => assert_eq!(rule.reasoning, agent.reasoning, "{}", agent.id),
            None => assert!(agent.unreported_usage.is_some(), "{}", agent.id),
        }
    }
}

/// Grok's prompt answers state a turn's spend in `_meta.usage` and nothing in the protocol's
/// `usage`, so its row reads them there and the protocol's rule reads nothing from them; dsh's
/// state none at all. Shaped on the xai-org/grok-build 2bdd1d6a63 source's `PromptUsage`, not on
/// a capture, until the rows' hold lifts on one.
#[test]
fn grok_is_read_off_its_answers_meta_and_dsh_under_no_rule() {
    let turns = [
        r#"{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn","_meta":{"inputTokens":9,"outputTokens":2,"usage":{"inputTokens":1200,"outputTokens":40,"totalTokens":1240,"cachedReadTokens":1000,"cacheCreationTokens":50,"reasoningTokens":30}}}}"#,
        r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn","_meta":{"usage":{"inputTokens":300,"outputTokens":10,"totalTokens":310,"cachedReadTokens":0,"reasoningTokens":0}}}}"#,
    ]
    .join("\n");
    assert_eq!(
        usage_of(Harness::Acp, Some("grok"), &turns),
        Some(reasoning(tokens(500, 50, 1000, 0), 30))
    );
    assert_eq!(
        usage_of(Harness::Acp, Some("some-agent --acp"), &turns),
        None
    );
    let dsh = r#"{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}"#;
    assert_eq!(usage_of(Harness::Acp, Some("dsh"), dsh), None);
}

#[test]
fn an_acp_session_sums_its_turns_and_ignores_context_occupancy() {
    let turns = [
        r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"usage_update","used":23739,"size":258400}}}"#,
        r#"{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn","usage":{"inputTokens":10,"outputTokens":1,"cachedReadTokens":100,"totalTokens":111}}}"#,
        r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn","usage":{"inputTokens":20,"outputTokens":2,"cachedWriteTokens":5,"totalTokens":27}}}"#,
    ]
    .join("\n");
    assert_eq!(
        usage_of(Harness::Acp, Some("opencode"), &turns),
        Some(reasoning(tokens(30, 3, 100, 5), 0))
    );
    // A session that only ever reported occupancy, and a prompt response with no usage at all,
    // made no claim about spend.
    let silent = [
        r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"usage_update","used":23739,"size":258400}}}"#,
        r#"{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}"#,
    ]
    .join("\n");
    assert_eq!(usage_of(Harness::Acp, Some("opencode"), &silent), None);
}
