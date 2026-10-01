//! **Bare `marion` and `marion ls`**: the home screen, and the agent forest it watches as lines
//! when there is no terminal or one node's detail is asked for.

use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use marion_supervisor::socket;

use super::cli::{self, Exit, Place, Word, Words};
use super::{resolve_project, usage};

/// `marion ls [<id>] [--attention] [--repo <path>] [--state-dir <path>]` — and `marion list`,
/// which is the same command printed as lines.
#[derive(Debug, Default, PartialEq, Eq)]
struct ListArgs {
    target: Option<String>,
    /// Keep only the nodes `tree::attention_of` names; a filter is text, so it prints lines.
    attention: bool,
    /// Lines even on a terminal (`--plain`, or the old `marion list`).
    plain: bool,
    place: Place,
}

fn parse_list(argv: &[String]) -> Result<ListArgs, Exit> {
    let mut words = Words::after_verb(argv);
    let mut args = ListArgs::default();
    while let Some(word) = words.next()? {
        match word {
            Word::Flag("--attention", v) => args.attention = cli::switch("--attention", v)?,
            Word::Flag("--plain", v) => args.plain = cli::switch("--plain", v)?,
            Word::Flag(f, v) if args.place.take(f, v, &mut words)? => {}
            Word::Flag(f, _) => return Err(cli::unknown(f)),
            Word::Plain(id) if args.target.is_none() => args.target = Some(id.to_string()),
            Word::Plain(extra) => return Err(Exit::Usage(format!("unexpected `{extra}`"))),
        }
    }
    Ok(args)
}

/// **The whole of `marion ls`.** With an agent: that agent's detail as text (what marion sent it,
/// its messages, its tokens, where it works and how it ended), which is what the Watch tab's
/// expansion shows. Without one, on a terminal: the home screen on its Watch tab. Without one and
/// with no terminal — a pipe, a script — or with `--attention`: the forest one node per line,
/// because there is nobody to press a key or the operator asked for a filtered list. It starts no
/// supervisor.
pub(super) fn ls_main(argv: &[String]) -> Result<ExitCode, Exit> {
    let mut args = parse_list(argv)?;
    // The old `marion list` is `ls --plain`.
    args.plain |= argv.first().is_some_and(|w| w == "list");
    let interactive = !args.plain && io::stdin().is_terminal() && io::stdout().is_terminal();
    Ok(ls(args, interactive))
}

fn ls(args: ListArgs, interactive: bool) -> ExitCode {
    let Some((repo, state)) = resolve_project(&args.place) else {
        return ExitCode::FAILURE;
    };
    match args.target {
        Some(id) => ls_one(&id, &repo, &state),
        None if interactive && !args.attention => {
            home_on(marion_tui::home::Tab::Watch, repo, state)
        }
        None => list_lines(&repo, &state, args.attention),
    }
}

/// Bare `marion`: the home screen on Start, for the repository of the working directory.
pub(super) fn home_main() -> ExitCode {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        usage()
    }
    let Some((repo, state)) = resolve_project(&Place::default()) else {
        return ExitCode::FAILURE;
    };
    home_on(marion_tui::home::Tab::Start, repo, state)
}

fn home_on(tab: marion_tui::home::Tab, repo: PathBuf, state: PathBuf) -> ExitCode {
    let opts = marion_supervisor::home::session::Options { repo, state, tab };
    match marion_supervisor::home::session::run(&opts) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("marion: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `marion ls <id>`: one node's detail, as text.
///
/// When nobody is serving the project, the node as the journal and its contract left it
/// ([`marion_supervisor::tree::JournalView`]), printed by the same [`detail_text`] — a node on a
/// retired harness too, headed by its [`marion_supervisor::tree::retired_line`].
fn ls_one(target: &str, repo: &Path, state: &Path) -> ExitCode {
    use marion_supervisor::tree;
    let offline = tree::JournalView::open(repo, state);
    let found = offline.and_then(|view| match view {
        Some(view) => {
            eprintln!("{FROM_JOURNAL}");
            let nodes = view.nodes();
            match view.retired(target) {
                Some((line, d)) => Ok((line, None, d, nodes)),
                None => view
                    .node(target)
                    .map(|(n, d)| (tree::list_line(&n), Some(n.agent_id), d, nodes)),
            }
        }
        None => live_node(target, repo, state)
            .map(|(n, d, nodes)| (tree::list_line(&n), Some(n.agent_id), d, nodes)),
    });
    match found {
        Ok((head, id, detail, nodes)) => {
            let rollup = marion_supervisor::rollup::Rollup::build(&nodes);
            let subtree = id
                .as_ref()
                .filter(|id| rollup.has_children(id))
                .and_then(|id| rollup.get(id));
            // A task, a narrative and a stream line are node-authored text.
            print!(
                "{}",
                marion_supervisor::printable::printable(&detail_text(&head, &detail, subtree))
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("marion: {e}");
            ExitCode::FAILURE
        }
    }
}

/// What `marion list` and `marion ls <id>` say on stderr when they answer from the journal, so an
/// operator knows the listing is a record rather than a live view; stdout keeps its one shape.
const FROM_JOURNAL: &str = "marion: no supervisor is serving; this is the journal's record";

/// `ls_one`'s answer from the serving supervisor: its `tree/subscribe` snapshot to resolve the
/// target, then `node/get` with the activity's tail.
fn live_node(
    target: &str,
    repo: &Path,
    state: &Path,
) -> Result<
    (
        marion_core::proto::NodeSummary,
        marion_core::proto::result::NodeDetail,
        Vec<marion_core::proto::NodeSummary>,
    ),
    String,
> {
    use marion_supervisor::tree;
    tree::snapshot(repo, state).and_then(|nodes| {
        let id = tree::resolve_target(target, &nodes)?;
        let node = nodes
            .iter()
            .find(|n| n.agent_id == id)
            .cloned()
            .ok_or_else(|| format!("no node `{target}` in this project's forest"))?;
        let sock = socket::socket_paths(state, &socket::project_root(repo), socket::own_uid());
        let got = marion_supervisor::courier::node_get_with(
            &sock,
            &id,
            Some(marion_core::proto::params::ActivityCursor::Tail),
        )
        .map_err(|e| e.to_string())?;
        Ok((node, got.detail, nodes))
    })
}

/// A node's `head` line and its detail as the lines `marion ls <id>` prints. Tokens only, never a
/// price.
fn detail_text(
    head: &str,
    d: &marion_core::proto::result::NodeDetail,
    subtree: Option<&marion_supervisor::rollup::Totals>,
) -> String {
    use marion_core::contract::Workspace;
    let mut out = format!("{head}\n");
    let mut kv = |k: &str, v: &str| {
        out.push_str(&format!(
            "  {k:<10} {v}
"
        ))
    };
    if let Some(t) = subtree {
        kv("subtree", &marion_supervisor::tree::subtree_words(t));
    }
    if let Some(t) = &d.task {
        for (i, line) in t.prompt.lines().enumerate() {
            kv(if i == 0 { "task" } else { "" }, line);
        }
        for a in &t.acceptance {
            kv("accept", a);
        }
        for v in &t.verification {
            kv("verify", v);
        }
    }
    for m in &d.messages {
        kv(
            "message",
            &format!("{} {} · {} bytes · {}", m.at, m.from, m.len, m.outcome),
        );
    }
    if let Some(u) = d.usage {
        kv(
            "tokens",
            &format!(
                "{} in · {} out · {} cached",
                u.input, u.output, u.cache_read
            ),
        );
    }
    if let Some(w) = &d.workspace {
        let (path, branch) = match w {
            Workspace::Worktree { path, branch } => (path, Some(branch)),
            Workspace::SharedCwd { path } => (path, None),
        };
        kv("workspace", &path.display().to_string());
        if let Some(b) = branch {
            kv("branch", b);
        }
    }
    if let Some(c) = &d.completion {
        kv("result", c.status.word());
        if let Some(n) = &c.narrative {
            kv("said", n.lines().next().unwrap_or(""));
        }
        if let Some(d) = &c.diff {
            kv(
                "diff",
                &format!("+{} −{} · {} files", d.added, d.removed, d.files),
            );
        }
        if let Some(b) = &c.branch {
            kv("merge", &marion_core::contract::merge_command(b));
        }
    }
    if let Some(page) = &d.stream {
        if let Some(why) = &page.unread {
            kv("activity", why);
        }
        for l in &page.lines {
            kv(
                "",
                &format!("{}  {}", l.at.get(11..19).unwrap_or(&l.at), l.text),
            );
        }
    }
    out
}

/// The forest, one [`marion_supervisor::tree::list_line`] per node, filtered to the nodes that
/// need the operator under `attention`: `marion list`, and `marion ls` without a terminal.
fn list_lines(repo: &Path, state: &Path, attention: bool) -> ExitCode {
    use marion_supervisor::tree;
    // The live snapshot while a supervisor serves; the journal's record once nobody does.
    let nodes = tree::JournalView::open(repo, state).and_then(|view| match view {
        Some(view) => {
            eprintln!("{FROM_JOURNAL}");
            Ok(view.nodes())
        }
        None => tree::snapshot(repo, state),
    });
    let nodes = match nodes {
        Ok(nodes) => nodes,
        Err(e) => {
            eprintln!("marion: {e}");
            return ExitCode::FAILURE;
        }
    };
    let rollup = marion_supervisor::rollup::Rollup::build(&nodes);
    let mut out = io::stdout().lock();
    for node in nodes
        .iter()
        .filter(|n| !attention || tree::attention_of(n).is_some())
    {
        let mut line = tree::list_line(node);
        if let Some(t) = rollup
            .get(&node.agent_id)
            .filter(|_| rollup.has_children(&node.agent_id))
        {
            line.push_str(&format!(" · {}", tree::subtree_words(t)));
        }
        if writeln!(out, "{}", marion_supervisor::printable::printable(&line)).is_err() {
            // A closed stdout — `marion list | head -1` — is the reader's decision, not a failure.
            return ExitCode::SUCCESS;
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    /// **`marion ls` takes an optional id, `--attention` and the two flags that choose a
    /// supervisor, and nothing else** — for `parse_attach`'s reason: a mistyped `--state-dir` that
    /// fell through would list the empty forest under `$HOME` and report every agent as absent.
    #[test]
    fn ls_takes_an_id_attention_and_the_project_flags_and_refuses_the_rest() {
        let bare = parse_list(&words(&["ls"])).expect("`marion ls` parses");
        assert_eq!(bare, ListArgs::default());
        let full = parse_list(&words(&[
            "list",
            "a-1",
            "--attention",
            "--repo",
            "/r",
            "--state-dir",
            "/s",
        ]))
        .expect("every flag parses");
        assert_eq!(full.target.as_deref(), Some("a-1"));
        assert!(full.attention);
        assert_eq!(full.place.repo.as_deref(), Some(Path::new("/r")));
        assert_eq!(full.place.state_dir.as_deref(), Some("/s"));
        for bad in [
            vec!["ls", "a-1", "b-2"],
            vec!["ls", "--repo"],
            vec!["ls", "--state-dir"],
            vec!["ls", "--canned"],
            vec!["ls", "--attention=yes"],
        ] {
            assert!(parse_list(&words(&bad)).is_err(), "{bad:?} was accepted");
        }
    }

    /// **`ls <id>` says what a landed branch changed**, beside the command that merges it: the
    /// detail's diff stat as one `diff` line, and no such line for a node that landed nothing — an
    /// absent stat is git not being able to say, not a change of zero.
    #[test]
    fn the_detail_shows_a_landed_diff_stat_only_when_there_is_one() {
        use marion_core::proto::result::{CompletionSummary, DiffStat, NodeDetail};
        let node = marion_core::proto::NodeSummary {
            widened: vec![],
            budget: None,
            changed: None,
            agent_id: marion_core::contract::AgentId("019f-a".into()),
            parent_id: None,
            name: None,
            agent_type: "worker".into(),
            harness: marion_core::harness::Harness::ALL[0],
            harness_version: None,
            depth: 0,
            state: marion_core::node::NodeState::Exited(marion_core::contract::ExitStatus::Ok),
            reap_state: marion_core::node::ReapState::Live,
            timeout: marion_core::encoding::Duration::from_secs(60),
            pane: false,
            started_at: None,
            ended_at: None,
            tokens: None,
            attention: None,
            endpoint: None,
            race: None,
            cancel: None,
            review_of: None,
            review: None,
            workflow: None,
        };
        let completion = |diff| CompletionSummary {
            status: marion_core::contract::ExitStatus::Ok,
            narrative: None,
            branch: Some("marion/t-1".into()),
            commit: None,
            changed_paths: 1,
            diff,
            exit: String::new(),
        };
        let with = NodeDetail {
            completion: Some(completion(Some(DiffStat {
                added: 6,
                removed: 3,
                files: 1,
            }))),
            ..Default::default()
        };
        let head = marion_supervisor::tree::list_line(&node);
        let text = detail_text(&head, &with, None);
        assert!(text.contains("  diff       +6 −3 · 1 files\n"), "{text}");
        assert!(
            text.contains("  merge      git merge --no-ff marion/t-1\n"),
            "{text}"
        );
        let without = NodeDetail {
            completion: Some(completion(None)),
            ..Default::default()
        };
        assert!(!detail_text(&head, &without, None).contains("diff"));
    }
}
