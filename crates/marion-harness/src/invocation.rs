//! The one piece of vocabulary every adapter shares.
//!
//! It lived in `claude_code.rs` while there was only one adapter, which made the Codex adapter
//! import it from the Claude Code module — a dependency between two peers that have nothing to do
//! with each other. Design §5.2 puts `Invocation` on the `HarnessAdapter` contract itself, so it
//! belongs to neither.

use std::path::PathBuf;

/// An argv + env pair, ready to spawn. Nothing here reaches a shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub program: String,
    pub args: Vec<String>,
    /// Start from an empty environment before applying [`Self::env`]. Canned profiles use this
    /// only when inheriting any operator/provider selector would defeat their isolation.
    pub clear_env: bool,
    pub env: Vec<(String, String)>,
    /// A version/initialize identity required by a version-specific canned ACP profile.
    pub pin: Option<crate::acp::AgentPin>,
    pub cwd: PathBuf,
    /// The model this invocation actually carries, in the harness's own spelling — or `None` where
    /// the harness takes none at all.
    ///
    /// It lives here, on the compiled result, rather than being re-derived by a second adapter
    /// method, for the reason every other derived path in this crate is derived once: two
    /// derivations of "which model" could disagree, and the one that ends up in
    /// `TaskContract.child.model` must be the one that went on the wire. `codex exec` takes no
    /// model argument, so the Codex adapter compiles `None` however loudly a caller asked for one.
    pub model: Option<String>,
}

impl Invocation {
    /// Apply the compiled environment policy to one process command.
    pub fn apply_environment(&self, command: &mut std::process::Command) {
        if self.clear_env {
            command.env_clear();
        }
        command.envs(self.env.iter().cloned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_environment_drops_a_hostile_parent_value_and_keeps_the_compiled_minimum() {
        let inv = Invocation {
            program: "/usr/bin/env".into(),
            args: vec![],
            clear_env: true,
            env: vec![
                ("PATH".into(), "/usr/bin:/bin".into()),
                ("HOME".into(), "/isolated-home".into()),
            ],
            pin: None,
            cwd: "/".into(),
            model: None,
        };
        let mut command = std::process::Command::new(&inv.program);
        command.env("CLAUDE_CODE_EXECUTABLE", "/hostile/operator/override");
        inv.apply_environment(&mut command);
        let output = command.output().expect("the real child process starts");
        assert!(output.status.success());
        let env = String::from_utf8(output.stdout).expect("env prints UTF-8 values");
        assert!(env.lines().any(|line| line == "PATH=/usr/bin:/bin"));
        assert!(env.lines().any(|line| line == "HOME=/isolated-home"));
        assert!(!env.contains("CLAUDE_CODE_EXECUTABLE"));
    }
}
