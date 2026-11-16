//! marion-harness — adapters that compile a launch spec into argv + env.
//!
//! Control is config-time (README ground rule 1): marion owns the launch configuration and never
//! parses a pty. Every flag these adapters emit was measured against an installed binary.
//!
//! [`HarnessAdapter`] is the seam (design §5.2): one trait per harness, whose `compile` step *is*
//! the adapter contract — an agent type compiles to argv + env + config + MCP injection. The
//! per-harness free functions below remain the implementations behind it, and stay public because
//! their tests are the measurements.

pub mod acp;
pub mod acp_probe;
pub mod adapter;
pub mod antigravity;
pub(crate) mod auth;
pub mod authority;
pub mod caps;
pub mod claude_code;
pub mod cline;
pub mod codex;
pub mod containment;
pub mod copilot;
pub mod env_filter;
pub mod goose;
pub mod grammar;
pub mod hermes;
pub mod invocation;
pub mod jsonl_channel;
pub mod mcp_bridge;
pub mod native;
pub mod opencode;
pub mod os_sandbox;
pub mod pi;
pub mod probe;
pub mod profile;
pub mod qwen;
pub mod row_file;
pub mod rpc_channel;
pub mod spec;
pub mod stream;
pub mod surfaces;
pub mod sweep;
pub mod tree_file;

pub use acp::AcpAdapter;
pub use acp::{AcpError, AgentHandshake};
pub use adapter::{
    Extras, HarnessAdapter, HarnessError, LaunchSpec, McpDeclaration, McpRoute, SpawnCtx,
    adapter_for, adapter_for_type, writes_files,
};
pub use antigravity::AntigravityAdapter;
pub use auth::{
    Auth, Billing, auth_failure_line, failure_cause, limit_window, reported_failure_cause,
    resets_phrase,
};
pub use caps::{Capabilities, advertised, static_caps};
pub use claude_code::ClaudeCodeAdapter;
pub use claude_code::mcp_config_json;
pub use cline::ClineAdapter;
pub use codex::CodexAdapter;
pub use codex::config_toml;
pub use copilot::CopilotAdapter;
pub use mcp_bridge::{AGENT_ID_ENV, AGENT_TYPE_ENV, BridgeEnv, DEPTH_ENV, READY_FILE_ENV};
pub use native::{
    NativeDocument, NativeEnvironmentView, NativeInjection, NativeInjectionAdapter,
    NativeInjectionError, NativeInvocation, NativeNodeContext, NativeProcessBase,
    NativeTerminalGeometry, PreparedNativeLaunch, SpecNativeAdapter, assemble_native,
    native_adapter, validate_native_process_values,
};
pub use opencode::OpenCodeAdapter;
pub use pi::PiAdapter;
// `opencode` is addressed by module path rather than flattened here. It defines an
// `MCP_ALIAS` and spells marion's tool names differently — a flattened emitter would make the
// harness a caller is configuring invisible at the use site, which is the exact confusion §3.1's
// per-harness-spelling rule exists to prevent.
pub use invocation::{Invocation, TMPDIR_ENV};
pub use stream::{CallOutcome, ChildExit, FrameSplitter, MarionCall, StreamOutcome, json_frames};
pub use surfaces::{
    ControlTransport, DisplaySurface, ExecutionSurfaces, ObservationSource, PtyWitness, TypedKind,
};

/// Dotted versions, compared numerically part by part (`1.18.30` > `1.18.4`); a non-numeric part
/// compares as zero.
pub fn cmp_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let parts = |v: &str| -> Vec<u64> { v.split('.').map(|p| p.parse().unwrap_or(0)).collect() };
    parts(a).cmp(&parts(b))
}

/// The lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The lowercase hex SHA-256 of the file at `path`, read in blocks: a harness binary is a few
/// hundred megabytes (claude's single executable), and holding it whole to hash it buys nothing.
pub fn file_sha256(path: &std::path::Path) -> std::io::Result<String> {
    use sha2::Digest;
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = sha2::Sha256::new();
    let mut block = vec![0u8; 1 << 20];
    loop {
        match file.read(&mut block)? {
            0 => break,
            n => hasher.update(&block[..n]),
        }
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}
