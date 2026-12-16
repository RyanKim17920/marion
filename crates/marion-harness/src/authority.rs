//! **A child never receives more authority than its parent holds, on any axis.**
//!
//! A node delegates by naming an agent type, and that type decides what the child may do. Were a
//! type free to grant more than its caller holds, every limit on a node would be one `spawn` away
//! from gone: a read-only planner starts an implementer, a node without a shell starts one with a
//! shell, a sandboxed codex starts an unsandboxed claude. So one rule, on every axis, compares the
//! caller's authority with the child's ([`permits`]):
//!
//! * **write** — a parent that cannot write files cannot start a child that can;
//! * **shell** — a parent that cannot run commands cannot start a child that can;
//! * **read-only** — the two above together: a parent that can do neither (a planner, an
//!   orchestrator) starts only children that can do neither;
//! * **containment** — a parent its harness sandboxes cannot start a less-contained child
//!   ([`crate::containment`]);
//! * **approval mode** — a child cannot run in an approval mode its parent does not;
//! * **writable scope** — a child's scope ceiling stays inside its parent's ([`permits_scope`] does
//!   the same for a spawn's requested scope against what its caller was granted).
//!
//! **A node's authority is what its launch enforces, never what its type declares**
//! ([`Authority::launched`]): its type as launched (on its headless lane), its row's measured
//! hold on declared tools ([`crate::spec::ToolHold`]), and whether the launch holds it read-only
//! ([`Hold`]) behind a switch that refuses a write. A type declaring only `read` on a row that
//! grants writing without a declaration (codex, opencode) is read-only because marion launches it
//! behind that row's switch — and is refused at check time where the row has none. The launch
//! records the authority in the node's agent directory, and the node's own spawns are judged by
//! that record. The operator, and only the operator, can widen it deliberately for a tree
//! (user-level config or `marion run --allow-wider-children`), and then every widened delegation
//! is journaled.

use marion_core::agent_type::AgentType;
use marion_core::contract::Glob;

use serde::{Deserialize, Serialize};

use crate::containment::{self, Containment};

/// **A launch flag that puts a harness session in a read-only mode**, as a row states it: any of
/// `flags` followed by (or `=`-joined to) any of `values`. `marion claude --permission-mode plan`
/// is claude's; `marion codex --sandbox read-only` is codex's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadOnlyMode {
    pub flags: &'static [&'static str],
    pub values: &'static [&'static str],
}

/// **Whether a session launched with `argv` runs in one of its row's read-only modes**: what the
/// operator's own flags on `marion <harness> …` say, as far as marion can see them. A mode chosen
/// inside the session afterwards (claude's shift-tab) or set in the harness's own config files is
/// not visible here.
pub fn session_read_only(modes: &[ReadOnlyMode], argv: &[std::ffi::OsString]) -> bool {
    let args: Vec<&str> = argv.iter().filter_map(|a| a.to_str()).collect();
    args.iter().enumerate().any(|(i, arg)| {
        modes.iter().any(|m| {
            m.flags.iter().any(|flag| {
                let joined = arg
                    .strip_prefix(flag)
                    .and_then(|rest| rest.strip_prefix('='));
                let next = (arg == flag).then(|| args.get(i + 1).copied()).flatten();
                joined.or(next).is_some_and(|v| m.values.contains(&v))
            })
        })
    })
}

/// One axis a child's authority is compared with its parent's on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Axis {
    ReadOnly,
    Write,
    Shell,
    Containment,
    ApprovalMode,
    WritableScope,
}

impl Axis {
    /// The axis as the journal and a node's row name it.
    pub fn as_str(self) -> &'static str {
        match self {
            Axis::ReadOnly => "read-only",
            Axis::Write => "write",
            Axis::Shell => "shell",
            Axis::Containment => "containment",
            Axis::ApprovalMode => "approval-mode",
            Axis::WritableScope => "writable-scope",
        }
    }
}

/// **Why a launch holds a node to reading, or that it does not** — decided once, by the launch
/// path ([`Hold::of`], and the supervisor's `run::read_only_launch` that refuses where a row has no
/// switch), and recorded with the node's authority so its own spawns are judged by what it ran
/// under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Hold {
    /// Launched with its type's tools.
    Typed,
    /// Its type may only read ([`AgentType::reads_only`]): launched read-only on every row, and
    /// still a planner that delegates where its type is one.
    TypeReadsOnly,
    /// Its spawn asked for read-only: a reviewer, a workflow's read-only step, a `read_only`
    /// spawn. It delegates nothing that writes, whatever its type.
    Asked,
    /// The operator started the session in its harness's own read-only mode
    /// ([`session_read_only`]): the harness holds it, and it delegates nothing that writes.
    OperatorSession,
}

impl Hold {
    /// **How a launch of `t` is held**: asked for read-only (`asked`), or a type that may only
    /// read, or neither. One function for a root, a child, and the checks that judge a type
    /// before either launches, so the three cannot disagree.
    pub fn of(t: &AgentType, asked: bool) -> Hold {
        if asked {
            Hold::Asked
        } else if t.reads_only() {
            Hold::TypeReadsOnly
        } else {
            Hold::Typed
        }
    }

    /// Whether marion launches the node read-only: its row's switch applied, its writing tools
    /// dropped, its writable scope empty.
    pub fn is_read_only(self) -> bool {
        self != Hold::Typed
    }
}

/// **What a node can do, as its launch enforces it**: write files, run commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Acts {
    pub write: bool,
    pub shell: bool,
}

impl Acts {
    /// Neither.
    pub const NOTHING: Acts = Acts {
        write: false,
        shell: false,
    };

    /// Whether it does either.
    pub fn any(self) -> bool {
        self.write || self.shell
    }
}

/// **What a node of `t` launched under `hold` can do** — the one reading of a launch's
/// enforcement every question asks: the delegation rule, containment, §6.6's occupancy, the ACP
/// client's answers.
///
/// * A read-only launch on a row whose switch refuses a write ([`ReadOnly::blocks_writes`]), or a
///   session in the harness's own read-only mode, does neither.
/// * Otherwise the launch's tools decide — its type's, or `read` alone where it is read-only on a
///   row with no switch (a reviewer, recorded as unguarded) — unless its harness grants tools it
///   did not declare ([`ToolHold::grants_undeclared`]): then it does both, as codex and
///   `opencode run` do whatever `tools` says, and an `opencode acp` node declaring nothing does.
///
/// [`ReadOnly::blocks_writes`]: crate::spec::ReadOnly::blocks_writes
/// [`ToolHold::grants_undeclared`]: crate::spec::ToolHold::grants_undeclared
pub fn acts(t: &AgentType, hold: Hold) -> Acts {
    let switch = crate::adapter::read_only_rule(t.harness, t.acp_agent.as_deref());
    if hold == Hold::OperatorSession || (hold.is_read_only() && switch.blocks_writes()) {
        return Acts::NOTHING;
    }
    let tool_hold = crate::adapter::tool_hold(t.harness, t.acp_agent.as_deref());
    if hold.is_read_only() {
        // Launched with `read` alone and no switch behind it: what the row grants beyond that.
        let everything = tool_hold.grants_undeclared(&[marion_core::agent_type::TOOL_READ.into()]);
        return Acts {
            write: everything,
            shell: everything,
        };
    }
    let everything = tool_hold.grants_undeclared(&t.tools);
    Acts {
        write: t.writes_files(everything),
        shell: t.runs_commands(everything),
    }
}

/// What a node may do, read off its agent type, its row and how its launch holds it
/// ([`Authority::launched`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Authority {
    pub write: bool,
    pub shell: bool,
    pub containment: Containment,
    /// Whether its harness sandboxes it, so [`Self::containment`] is a limit it holds rather than a
    /// choice its grants made.
    pub sandboxed: bool,
    pub approval_mode: Option<String>,
    pub scope_ceiling: Vec<Glob>,
    /// A planner that may start children that write or run commands although it does neither
    /// ([`AgentType::delegates_writes`], marion-owned).
    pub delegates_writes: bool,
}

impl Authority {
    /// **The authority a node of type `t` holds, launched under `hold` on `host`** — the one
    /// function every node's authority comes from: a root's and a child's, written into its agent
    /// directory at launch and read back when it spawns, and a child's judged before it exists.
    /// `t` is the type as launched — on its headless lane — so the row read is the row that runs.
    pub fn launched(t: &AgentType, host: containment::Host, hold: Hold) -> Authority {
        let acts = acts(t, hold);
        let read_only = !acts.any();
        Authority {
            write: acts.write,
            shell: acts.shell,
            containment: containment::on(t, host, acts),
            // A read-only node's limit is the read-only axis: a sandbox it runs in bounds nothing
            // it may do.
            sandboxed: !read_only && containment::sandboxed_on(t, host, acts),
            approval_mode: t.approval_mode.clone(),
            scope_ceiling: t.scope_ceiling.clone(),
            // A planner delegates writes only as its type launches it: one asked to be read-only,
            // or in a read-only session, delegates nothing that writes.
            delegates_writes: t.delegates_writes
                && matches!(hold, Hold::Typed | Hold::TypeReadsOnly),
        }
    }

    /// The authority a node of type `t` holds when launched as its type launches it, with no
    /// sandbox of marion's: [`Self::launched`] for the questions asked of a type alone.
    pub fn of(t: &AgentType) -> Authority {
        Authority::launched(t, containment::Host::NONE, Hold::of(t, false))
    }

    fn read_only(&self) -> bool {
        !self.write && !self.shell
    }
}

/// Why a child was refused: the axis, the two types, and a sentence naming what differs and how
/// the operator can allow it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// Every axis the child exceeds its parent on, in [`Axis`] order; the first leads the sentence.
    pub axes: Vec<Axis>,
    pub parent: String,
    pub child: String,
    pub why: String,
}

/// What the operator does to allow a wider child: one sentence, shared by every refusal.
pub const FIX: &str = "To allow this, set `[delegation] allow_wider_children = true` in \
                       ~/.config/marion/config.toml, or run `marion run --allow-wider-children`.";

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {FIX}", self.why)
    }
}

/// **Whether a node of type `parent` may start a child of type `child`**, each launched as its
/// type launches it: `Ok` when the child holds no more than the parent on every axis, else a
/// [`Refusal`] naming each axis it exceeds. Pure: the types and their rows decide it.
pub fn permits(parent: &AgentType, child: &AgentType) -> Result<(), Refusal> {
    permits_between(
        &Authority::of(parent),
        &parent.name,
        &Authority::of(child),
        &child.name,
    )
}

/// [`permits`] over two authorities as their launches hold them ([`Authority::launched`]).
pub fn permits_between(
    p: &Authority,
    parent: &str,
    c: &Authority,
    child: &str,
) -> Result<(), Refusal> {
    let (pn, cn) = (parent, child);
    let mut axes = Vec::new();
    let mut why = Vec::new();
    if p.delegates_writes {
        // A planner built to delegate: what its children write and run is bounded by the other
        // axes, never by its own choice not to write.
    } else if p.read_only() && !c.read_only() {
        axes.push(Axis::ReadOnly);
        why.push(format!(
            "{pn} is read-only, so it can start only read-only agents; {cn} can write files or run \
             commands."
        ));
    } else {
        if c.write && !p.write {
            axes.push(Axis::Write);
            why.push(format!(
                "{pn} cannot write files, so it can't start {cn}, which can."
            ));
        }
        if c.shell && !p.shell {
            axes.push(Axis::Shell);
            why.push(format!(
                "{pn} cannot run commands, so it can't start {cn}, which can."
            ));
        }
    }
    if p.sandboxed && c.containment < p.containment {
        axes.push(Axis::Containment);
        why.push(format!(
            "{pn} runs sandboxed here; {cn} {}, so a {pn} agent can't start it.",
            c.containment.as_child()
        ));
    }
    if c.approval_mode.is_some() && c.approval_mode != p.approval_mode {
        axes.push(Axis::ApprovalMode);
        why.push(format!(
            "{cn} runs in approval mode `{}`, which {pn} does not have.",
            c.approval_mode.as_deref().unwrap_or_default()
        ));
    }
    if permits_scope(&p.scope_ceiling, &c.scope_ceiling).is_err() {
        axes.push(Axis::WritableScope);
        why.push(format!("{cn} may write outside the paths {pn} may write."));
    }
    if axes.is_empty() {
        Ok(())
    } else {
        Err(Refusal {
            axes,
            parent: pn.to_string(),
            child: cn.to_string(),
            why: why.join(" "),
        })
    }
}

/// **Whether a child's scope stays inside its parent's**: every glob of `child` covered by some
/// glob of `parent`. `Err` names the first that is not.
///
/// Decided textually and in the safe direction: a parent glob covers a child glob when it is `**`,
/// the same glob, or `<dir>/**` over a child glob under `<dir>/`. Anything else — two unrelated
/// wildcard patterns whose overlap only a filesystem could settle — is refused, since a
/// wrongly-admitted scope is a child writing where its parent could not, and a wrongly-refused one
/// is a spawn that names a narrower scope.
pub fn permits_scope(parent: &[Glob], child: &[Glob]) -> Result<(), String> {
    let covers = |p: &str, c: &str| {
        p == "**"
            || p == c
            || p.strip_suffix("/**")
                .is_some_and(|dir| c.starts_with(&format!("{dir}/")) && !c.contains(".."))
    };
    match child
        .iter()
        .find(|c| !parent.iter().any(|p| covers(&p.0, &c.0)))
    {
        None => Ok(()),
        Some(c) => Err(format!("`{}` is outside the parent's scope", c.0)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use marion_core::agent_type::{builtin, builtin_names};

    /// **A contained codex starts a claude implementer where marion's sandbox contains it too**,
    /// with no opt-in; under the operator's own login the claude child is uncontained and the
    /// refusal stands until the operator opts the tree in.
    #[test]
    fn a_codex_starts_claude_without_opt_in_where_marions_sandbox_contains_it() {
        let codex = builtin("codex").unwrap();
        let claude = builtin("claude").unwrap();
        let on = |auth, os_sandbox| {
            let host = crate::containment::Host { auth, os_sandbox };
            permits_between(
                &Authority::launched(&codex, host, Hold::Typed),
                &codex.name,
                &Authority::launched(&claude, host, Hold::Typed),
                &claude.name,
            )
        };
        assert_eq!(on(crate::Auth::Canned, true), Ok(()));
        let refused = on(crate::Auth::Inherited, true).expect_err("uncontained under a live login");
        assert_eq!(refused.axes, vec![Axis::Containment]);
        assert!(
            on(crate::Auth::Canned, false).is_err(),
            "no sandbox on this host"
        );
    }

    /// **The sweep: every pair of built-in types**, each judged against the rule stated axis by
    /// axis from the two types alone. A pair is permitted exactly when the child exceeds its parent
    /// on no axis, and a refusal names every axis it does.
    #[test]
    fn every_pair_of_built_in_types_is_judged_axis_by_axis() {
        let names = builtin_names();
        assert!(names.len() > 5, "the sweep covers the whole table");
        for pn in names.iter() {
            for cn in names.iter() {
                let (parent, child) = (builtin(pn).unwrap(), builtin(cn).unwrap());
                let (p, c) = (Authority::of(&parent), Authority::of(&child));
                let mut expect = Vec::new();
                if p.delegates_writes {
                } else if p.read_only() && !c.read_only() {
                    expect.push(Axis::ReadOnly);
                } else {
                    if c.write && !p.write {
                        expect.push(Axis::Write);
                    }
                    if c.shell && !p.shell {
                        expect.push(Axis::Shell);
                    }
                }
                if p.sandboxed && c.containment < p.containment {
                    expect.push(Axis::Containment);
                }
                if c.approval_mode.is_some() && c.approval_mode != p.approval_mode {
                    expect.push(Axis::ApprovalMode);
                }
                if permits_scope(&p.scope_ceiling, &c.scope_ceiling).is_err() {
                    expect.push(Axis::WritableScope);
                }
                match permits(&parent, &child) {
                    Ok(()) => assert!(expect.is_empty(), "{pn} -> {cn} permitted over {expect:?}"),
                    Err(r) => {
                        assert_eq!(r.axes, expect, "{pn} -> {cn}");
                        let said = r.to_string();
                        assert!(said.contains(*pn) && said.contains(*cn), "{said}");
                        assert!(said.ends_with(FIX), "{said}");
                    }
                }
                // A type may always start its own kind.
                if pn == cn {
                    assert!(permits(&parent, &child).is_ok(), "{pn} -> itself");
                }
            }
        }
    }

    /// The axes, one by one, on types that differ on exactly that axis.
    #[test]
    fn each_axis_refuses_by_name() {
        let ty = |n: &str| builtin(n).unwrap();
        let axes = |p: &str, c: &str| permits(&ty(p), &ty(c)).err().map(|r| r.axes);
        // The built-in planners delegate writes; a read-only type that is not one does not.
        assert_eq!(axes("claude-orchestrator", "claude"), None);
        assert_eq!(axes("claude-orchestrator", "codex"), None);
        let mut reader = ty("claude-orchestrator");
        reader.delegates_writes = false;
        assert_eq!(
            permits(&reader, &ty("claude")).err().map(|r| r.axes),
            Some(vec![Axis::ReadOnly])
        );
        // A planner is still bounded on the other axes.
        let mut narrow_planner = ty("claude-orchestrator");
        narrow_planner.scope_ceiling = vec![Glob("src/**".into())];
        assert_eq!(
            permits(&narrow_planner, &ty("codex")).err().map(|r| r.axes),
            Some(vec![Axis::WritableScope])
        );
        assert_eq!(axes("codex", "claude"), Some(vec![Axis::Containment]));
        assert_eq!(axes("claude", "codex"), None);
        assert_eq!(axes("claude", "claude-orchestrator"), None);
        assert_eq!(axes("codex", "claude-orchestrator"), None);

        let mut shell_only = ty("claude");
        shell_only.tools = vec!["read".into(), "bash".into()];
        let mut write_only = ty("claude");
        write_only.tools = vec!["read".into(), "write".into(), "edit".into()];
        let r = permits(&write_only, &shell_only).unwrap_err();
        assert_eq!(r.axes, vec![Axis::Shell]);
        assert!(r.why.contains("cannot run commands"), "{}", r.why);

        let mut moded = ty("acp-qwen");
        moded.approval_mode = Some("agent-full-access".into());
        let r = permits(&ty("acp-qwen"), &moded).unwrap_err();
        assert_eq!(r.axes, vec![Axis::ApprovalMode]);
        assert!(permits(&moded, &moded).is_ok());

        let mut narrow = ty("claude");
        narrow.scope_ceiling = vec![Glob("src/**".into())];
        let r = permits(&narrow, &ty("claude")).unwrap_err();
        assert_eq!(r.axes, vec![Axis::WritableScope]);
        assert!(permits(&ty("claude"), &narrow).is_ok());
    }

    /// **A read-only launch is read from the operator's flags, as each row states them**, in
    /// both spellings, and nothing else reads as one.
    #[test]
    fn a_read_only_session_is_read_from_the_rows_own_flags() {
        let os = |v: &[&str]| v.iter().map(std::ffi::OsString::from).collect::<Vec<_>>();
        let claude =
            crate::adapter::harness_spec(marion_core::harness::Harness::ClaudeCode).read_only_modes;
        assert!(session_read_only(
            claude,
            &os(&["--permission-mode", "plan"])
        ));
        assert!(session_read_only(
            claude,
            &os(&["--model", "x", "--permission-mode=plan"])
        ));
        assert!(!session_read_only(
            claude,
            &os(&["--permission-mode", "acceptEdits"])
        ));
        assert!(!session_read_only(
            claude,
            &os(&["plan", "--permission-mode"])
        ));
        let codex =
            crate::adapter::harness_spec(marion_core::harness::Harness::Codex).read_only_modes;
        assert!(session_read_only(codex, &os(&["-s", "read-only"])));
        assert!(session_read_only(codex, &os(&["--sandbox=read-only"])));
        assert!(!session_read_only(
            codex,
            &os(&["--sandbox", "workspace-write"])
        ));

        // Such a session is a read-only non-delegator, even on claude's implementer type.
        let planning = Authority::launched(
            &builtin("claude").unwrap(),
            crate::containment::Host::NONE,
            Hold::OperatorSession,
        );
        let child = |n: &str| Authority::of(&builtin(n).unwrap());
        let r = permits_between(&planning, "claude", &child("codex"), "codex").unwrap_err();
        assert_eq!(r.axes, vec![Axis::ReadOnly]);
        assert!(
            permits_between(
                &planning,
                "claude",
                &child("claude-orchestrator"),
                "claude-orchestrator"
            )
            .is_ok()
        );
    }

    #[test]
    fn a_scope_stays_inside_its_parents() {
        let g = |v: &[&str]| v.iter().map(|s| Glob(s.to_string())).collect::<Vec<_>>();
        assert!(permits_scope(&g(&["**"]), &g(&["src/**", "docs/*.md"])).is_ok());
        assert!(permits_scope(&g(&["src/**"]), &g(&["src/a/**", "src/b.rs"])).is_ok());
        assert!(permits_scope(&g(&["src/**"]), &g(&["**"])).is_err());
        assert!(permits_scope(&g(&["src/**"]), &g(&["docs/**"])).is_err());
        assert!(permits_scope(&g(&["src/**"]), &g(&["src/../etc/**"])).is_err());
        assert!(permits_scope(&g(&["src/*.rs"]), &g(&["src/*.rs"])).is_ok());
    }

    /// Every row a built-in runs on, ACP agents apart, as a bare type there declaring `tools`.
    fn on_every_row(tools: &[&str]) -> Vec<AgentType> {
        let mut out: Vec<AgentType> = Vec::new();
        for name in builtin_names() {
            let b = builtin(name).unwrap();
            if out
                .iter()
                .any(|t| t.harness == b.harness && t.acp_agent == b.acp_agent)
            {
                continue;
            }
            out.push(AgentType {
                name: format!("{name}-{}", tools.join("+")),
                tools: tools.iter().map(|t| t.to_string()).collect(),
                acp_agent: b.acp_agent.clone(),
                ..AgentType::defaults(name, "d", b.harness)
            });
        }
        out
    }

    /// **A type declaring only `read` is read-only exactly where its row's switch refuses a
    /// write** — codex's read-only sandbox, opencode's permission block on either lane, a verified
    /// tools axis — and a node asked to be read-only, or in the operator's read-only session, is
    /// read-only there too. Was: codex and both opencode lanes counted such a type as writing and
    /// running commands, because their rows grant both without a declaration, so a read-only node
    /// there could start any writer.
    #[test]
    fn a_read_only_launch_does_nothing_where_its_rows_switch_refuses_a_write() {
        let mut held = 0;
        for t in on_every_row(&["read"]) {
            let switch = crate::adapter::read_only_rule(t.harness, t.acp_agent.as_deref());
            for hold in [Hold::of(&t, false), Hold::Asked] {
                assert!(hold.is_read_only(), "{}", t.name);
                let a = acts(&t, hold);
                if switch.blocks_writes() {
                    assert_eq!(a, Acts::NOTHING, "{} {hold:?}", t.name);
                    held += 1;
                }
            }
            assert_eq!(acts(&t, Hold::OperatorSession), Acts::NOTHING, "{}", t.name);
        }
        assert!(held > 10, "the rows with a switch were judged");
        let codex = &on_every_row(&["read"])
            .into_iter()
            .find(|t| t.harness == marion_core::harness::Harness::Codex)
            .unwrap();
        let a = Authority::of(codex);
        assert!(!a.write && !a.shell, "{a:?}");
        assert!(
            !a.sandboxed,
            "a read-only node's limit is the read-only axis"
        );
    }

    /// **A row's hold on declared tools decides what a typed launch does**: claude offers what is
    /// declared, `opencode acp` denies the undeclared (and offers everything to a type declaring
    /// nothing), and codex and `opencode run` grant everything whatever is declared.
    #[test]
    fn a_rows_hold_on_declared_tools_decides_what_a_typed_launch_does() {
        use crate::spec::ToolHold;
        use marion_core::harness::Harness;
        let ty = |h: Harness, acp: Option<&str>, tools: &[&str]| AgentType {
            tools: tools.iter().map(|t| t.to_string()).collect(),
            acp_agent: acp.map(str::to_string),
            ..AgentType::defaults("t", "d", h)
        };
        let typed = |t: &AgentType| acts(t, Hold::Typed);
        let edit = ["read", "edit"];
        assert_eq!(
            crate::adapter::tool_hold(Harness::Acp, Some("opencode")),
            ToolHold::GatedWhenDeclared
        );
        let gated = ty(Harness::Acp, Some("opencode"), &edit);
        assert_eq!(
            typed(&gated),
            Acts {
                write: true,
                shell: false
            }
        );
        assert_eq!(
            typed(&ty(Harness::Acp, Some("opencode"), &[])),
            Acts {
                write: true,
                shell: true
            }
        );
        for (h, acp) in [
            (Harness::OpenCode, None),
            (Harness::Codex, None),
            (Harness::Acp, Some("zed --acp")),
        ] {
            assert_eq!(
                crate::adapter::tool_hold(h, acp),
                ToolHold::Everything,
                "{h}"
            );
            assert_eq!(
                typed(&ty(h, acp, &edit)),
                Acts {
                    write: true,
                    shell: true
                },
                "{h}"
            );
        }
        assert_eq!(
            typed(&ty(Harness::ClaudeCode, None, &edit)),
            Acts {
                write: true,
                shell: false
            }
        );
        // A reviewer on a row with no switch is held to `read` alone, which there grants all.
        let cline = ty(Harness::Cline, None, &["read"]);
        assert!(!crate::adapter::read_only_rule(Harness::Cline, None).blocks_writes());
        assert_eq!(
            acts(&cline, Hold::Asked),
            Acts {
                write: true,
                shell: true
            }
        );
    }

    /// **The property: for any parent and child, on any row, with any tools, held any way, a
    /// child the rule permits never does more than its parent** — writes only where the parent
    /// writes, runs commands only where it does, is no less contained than a sandboxed parent —
    /// unless the parent is a planner that delegates; and every authority is the one its launch
    /// enforces ([`acts`]). Only the operator's opt-in, which the supervisor applies to a refusal,
    /// lets a wider child through.
    #[test]
    fn a_permitted_child_never_does_more_than_its_parent() {
        let verbs = ["read", "write", "edit", "bash"];
        let mut nodes = Vec::new();
        let hosts = [
            crate::containment::Host::NONE,
            crate::containment::Host {
                auth: crate::Auth::Canned,
                os_sandbox: true,
            },
        ];
        for mask in 0..16u8 {
            let tools: Vec<&str> = (0..4)
                .filter(|i| mask & (1 << i) != 0)
                .map(|i| verbs[i])
                .collect();
            for t in on_every_row(&tools) {
                for hold in [Hold::of(&t, false), Hold::Asked, Hold::OperatorSession] {
                    for host in hosts {
                        let a = Authority::launched(&t, host, hold);
                        assert_eq!(
                            (a.write, a.shell),
                            (acts(&t, hold).write, acts(&t, hold).shell),
                            "{} {hold:?}",
                            t.name
                        );
                        nodes.push((host, a, t.name.clone()));
                    }
                }
            }
        }
        assert!(nodes.len() > 1000, "{}", nodes.len());
        let mut permitted = 0usize;
        for (ph, p, pn) in &nodes {
            for (ch, c, cn) in &nodes {
                if ph != ch {
                    continue;
                }
                if permits_between(p, pn, c, cn).is_err() {
                    continue;
                }
                permitted += 1;
                assert!(!p.delegates_writes, "no generated type delegates");
                assert!(!c.write || p.write, "{pn} {p:?} -> {cn} {c:?}");
                assert!(!c.shell || p.shell, "{pn} {p:?} -> {cn} {c:?}");
                assert!(
                    !p.sandboxed || c.containment >= p.containment,
                    "{pn} {p:?} -> {cn} {c:?}"
                );
            }
        }
        assert!(permitted > 0);
    }
}
