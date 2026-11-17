//! **`marion workflow`**: the workflows a project and its operator define — `list` them, `show` one,
//! `check` a file before trusting it or running it, `run` one, `cancel` a run.

use marion_supervisor::{err, out, out_to};
use std::path::Path;
use std::process::ExitCode;

use marion_supervisor::verbs::sub;
use marion_supervisor::workflow_file::{self, LoadError, Source};

use super::cli::{self, Backend, Exit, Place, Word, Words};

/// What `marion workflow` was asked.
#[derive(Debug, Default)]
pub struct WorkflowArgs {
    pub verb: String,
    pub rest: Vec<String>,
    /// `run`'s `--input k=v` (and `--task` for `task`), in order.
    pub inputs: Vec<(String, String)>,
    pub detach: bool,
    /// `cancel --force`: kill the run's nodes now.
    pub force: bool,
    /// `run --budget-usd`: the run's dollar budget, in place of the workflow's own.
    pub budget_usd: Option<marion_core::price::Usd>,
    /// `run --wall 45m`: the run's wall clock in seconds, in place of the workflow's own.
    pub wall_secs: Option<u64>,
    pub place: Place,
    pub backend: Backend,
}

pub fn parse(argv: &[String]) -> Result<WorkflowArgs, Exit> {
    let mut words = Words::after_verb(argv);
    let mut args = WorkflowArgs::default();
    while let Some(word) = words.next()? {
        match word {
            Word::Flag(f, v) if args.place.take(f, v, &mut words)? => {}
            Word::Flag(f, v) if args.backend.take(f, v, &mut words)? => {}
            Word::Flag("--input", v) => {
                let kv = words.value("--input", v)?;
                let Some((k, val)) = kv.split_once('=') else {
                    return Err(Exit::Usage(format!("--input takes name=text, not `{kv}`")));
                };
                args.inputs.push((k.to_string(), val.to_string()));
            }
            Word::Flag("--task", v) => {
                let task = words.value("--task", v)?;
                args.inputs.push(("task".into(), task));
            }
            Word::Flag("--detach", v) => args.detach = cli::switch("--detach", v)?,
            Word::Flag("--force", v) => args.force = cli::switch("--force", v)?,
            Word::Flag("--budget-usd", v) => {
                let n = words.value("--budget-usd", v)?;
                args.budget_usd = Some(cli::dollars("--budget-usd", &n)?);
            }
            Word::Flag("--wall", v) => {
                let w = words.value("--wall", v)?;
                args.wall_secs = Some(
                    marion_core::workflow::parse_duration(&w)
                        .filter(|s| *s > 0)
                        .ok_or_else(|| {
                            Exit::Usage(format!(
                                "--wall takes a duration like 45m or 1h30m, not `{w}`"
                            ))
                        })?,
                );
            }
            Word::Flag(f, _) => return Err(cli::unknown(f)),
            Word::Plain(w) if args.verb.is_empty() => args.verb = w.to_string(),
            Word::Plain(w) => args.rest.push(w.to_string()),
        }
    }
    let want = |n: usize, usage: &str| {
        if args.rest.len() == n {
            Ok(())
        } else {
            Err(Exit::Usage(usage.to_string()))
        }
    };
    match args.verb.as_str() {
        "list" => want(0, "`marion workflow list` takes no name")?,
        "show" => want(1, "usage: marion workflow show <name>")?,
        "check" => want(1, "usage: marion workflow check <file>")?,
        "run" => want(
            1,
            "usage: marion workflow run <name> [--input name=text]… [--budget-usd <n>] \
             [--wall <45m>] [--detach]",
        )?,
        "status" => want(1, "usage: marion workflow status <run id>")?,
        sub::CANCEL => want(1, "usage: marion workflow cancel <run id> [--force]")?,
        "" => {
            return Err(Exit::Usage(
                "say list, show <name>, check <file>, run <name>, status <run id> or cancel \
                 <run id>"
                    .into(),
            ));
        }
        other => {
            return Err(Exit::Usage(format!(
                "`{other}` is not a workflow verb; try list, show, check, run, status or cancel"
            )));
        }
    }
    if args.verb != "run" && (args.budget_usd.is_some() || args.wall_secs.is_some()) {
        return Err(Exit::Usage(
            "--budget-usd and --wall are for `marion workflow run`".into(),
        ));
    }
    Ok(args)
}

pub fn main(argv: &[String]) -> Result<ExitCode, Exit> {
    let args = parse(argv)?;
    let Some((repo, state)) = super::resolve_project(&args.place) else {
        return Ok(ExitCode::FAILURE);
    };
    if args.verb == "run" {
        return Ok(run_workflow(&args, &repo, &state).unwrap_or_else(|code| code));
    }
    if args.verb == sub::CANCEL {
        return Ok(cancel_workflow(&args, &repo, &state));
    }
    if args.verb == "status" {
        return Ok(status_workflow(&args.rest[0], &repo, &state));
    }
    let user = workflow_file::user_dir();
    let mut out = std::io::stdout().lock();
    Ok(run(&args, &repo, user.as_deref(), &mut out))
}

/// The verbs over an explicit tree and user directory, writing to `out`.
pub fn run(
    args: &WorkflowArgs,
    repo: &Path,
    user: Option<&Path>,
    out: &mut dyn std::io::Write,
) -> ExitCode {
    let mut say = |line: String| {
        let _ = out_to!(out, "{line}");
    };
    match args.verb.as_str() {
        "list" => {
            // Never empty: the built-ins are always listed.
            for f in workflow_file::all(repo, user) {
                // Why it is invalid goes last, after where it is from, so a long reason runs on
                // rather than into the next column.
                let mut why = None;
                let state = match (workflow_file::check_found(repo, &f), &f.path) {
                    // The first clause only: a missing agent type's refusal goes on to list
                    // every type and the rows to add, which `show` and `check` print whole.
                    (Err(e), _) => {
                        let e = short(&e);
                        let first = e.lines().next().unwrap_or_default();
                        why = Some(first.split("; ").next().unwrap_or(first).to_string());
                        "invalid".to_string()
                    }
                    (Ok(_), _) if f.source == Source::User => "yours".to_string(),
                    (Ok(_), None) => "ready".to_string(),
                    (Ok((text, _)), Some(path)) => {
                        match marion_supervisor::trust::require_workflow(path, &text) {
                            Ok(()) => "trusted".into(),
                            Err(marion_supervisor::trust::TrustError::UntrustedWorkflow {
                                edited: true,
                                ..
                            }) => "edited since trusted".into(),
                            Err(_) => "not trusted".into(),
                        }
                    }
                };
                say(format!(
                    "{:<16} {:<8} {:<22} {}{}",
                    f.name,
                    f.source.word(),
                    state,
                    f.whence(),
                    why.map(|w| format!(" — {w}")).unwrap_or_default()
                ));
            }
            ExitCode::SUCCESS
        }
        "show" => {
            let name = &args.rest[0];
            let Some(found) = workflow_file::find(repo, user, name) else {
                err!(
                    "marion: {}",
                    LoadError::NotFound {
                        name: name.clone(),
                        repo: workflow_file::repo_dir(repo),
                        user: user.map(Path::to_path_buf),
                    }
                );
                return ExitCode::FAILURE;
            };
            match &found.path {
                Some(path) => describe_file(repo, path, &mut say),
                None => show_builtin(repo, &found, &mut say),
            }
        }
        "check" => describe_file(repo, Path::new(&args.rest[0]), &mut say),
        _ => ExitCode::from(2),
    }
}

/// `marion workflow run`: start the run on this project's supervisor (starting one where none is
/// listening), then watch it to its close and print its scoreboard — or, with `--detach`, return
/// once it is open. The exit code is the run's outcome.
fn run_workflow(args: &WorkflowArgs, repo: &Path, state: &Path) -> Result<ExitCode, ExitCode> {
    use marion_supervisor::{courier, socket};
    let project = marion_core::paths::ProjectDir::new(state, &socket::project_root(repo));
    // Held for as long as this command waits, so the supervisor has a client until the run ends.
    let (sock, _held) = super::held_supervisor(repo, state, &args.backend)?;
    let opened = courier::workflow_run(
        &sock,
        marion_core::proto::params::WorkflowRunParams {
            name: args.rest[0].clone(),
            inputs: args.inputs.iter().cloned().collect(),
            repo: repo.to_path_buf(),
            budget_usd: args.budget_usd,
            wall_secs: args.wall_secs,
        },
    )
    .map_err(|e| {
        err!("marion: {e}");
        ExitCode::FAILURE
    })?;
    err!(
        "marion: workflow {} is running as {} ({} steps)",
        opened.name,
        opened.wf_id.0,
        opened.steps
    );
    if args.detach {
        err!(
            "marion: `marion workflow status {}` shows its steps and spend",
            opened.wf_id.0
        );
        return Ok(ExitCode::SUCCESS);
    }
    let bound =
        marion_supervisor::mcp::wait_bound(None).saturating_mul(u32::from(opened.steps.max(1)));
    match courier::await_workflow(&sock, &project, &opened.wf_id, bound) {
        Ok(courier::WorkflowDelivered::Closed(result)) => {
            let nodes = marion_supervisor::tree::snapshot(repo, state).unwrap_or_else(|e| {
                err!("marion: could not read what the run spent: {e}");
                Vec::new()
            });
            marion_supervisor::printable::out_text(&closing(
                &result,
                &nodes,
                std::time::SystemTime::now(),
            ));
            Ok(
                if result.outcome == marion_core::workflow::Outcome::Succeeded {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                },
            )
        }
        Ok(courier::WorkflowDelivered::StillRunning) => {
            err!(
                "marion: workflow {} is still running after {} s; `marion workflow status {}` \
                 shows it",
                opened.wf_id.0,
                bound.as_secs(),
                opened.wf_id.0
            );
            Ok(ExitCode::FAILURE)
        }
        Err(e) => {
            err!("marion: {e}");
            Ok(ExitCode::FAILURE)
        }
    }
}

/// **What `workflow run` prints when the run closes**: its scoreboard, then what it spent against
/// its budget in the words `marion workflow status` uses — or nothing more where no step node was
/// read, since a spend of $0 there would be a guess.
fn closing(
    result: &marion_core::workflow::WorkflowResult,
    nodes: &[marion_core::proto::NodeSummary],
    now: std::time::SystemTime,
) -> String {
    let mut text = result.scoreboard();
    let ran = nodes
        .iter()
        .any(|n| n.workflow.as_ref().is_some_and(|b| b.wf_id == result.wf_id));
    if ran {
        let s = marion_supervisor::tree::WorkflowSummary::of(&result.wf_id, nodes, now);
        text.push_str(&format!("\nworkflow {}: {}", result.name, s.spend_words()));
    }
    text
}

/// `marion workflow status`: the run's steps with their state, and its spend against its budget —
/// the home screen's header row and preview, as lines. Starts no supervisor: a closed run is read
/// from the journal. A run no step node names (its first step failed before it launched one) is
/// read from the journal's own workflow records ([`marion_supervisor::tree::workflow_record_lines`]).
fn status_workflow(target: &str, repo: &Path, state: &Path) -> ExitCode {
    let forest = super::forest(repo, state, true);
    if let Some(code) = forest
        .as_ref()
        .ok()
        .and_then(|nodes| super::workflow_status(target, nodes))
    {
        return code;
    }
    let project =
        marion_core::paths::ProjectDir::new(state, &marion_supervisor::socket::project_root(repo));
    let recorded = marion_supervisor::journal::read(&project)
        .ok()
        .and_then(|replay| marion_supervisor::tree::workflow_record_lines(&replay, target));
    match (recorded, forest) {
        (Some(lines), _) => {
            for line in lines {
                out!("{}", marion_supervisor::printable::printable(&line));
            }
            ExitCode::SUCCESS
        }
        (None, Ok(_)) => {
            err!(
                "marion: no workflow run `{target}` in this project; `marion ls` lists each \
                 run above its steps"
            );
            ExitCode::FAILURE
        }
        (None, Err(e)) => {
            err!("marion: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `marion workflow cancel`: ask this project's running supervisor to stop the run, and say which
/// of its nodes that ended. Starts no supervisor: a run with none has nothing running.
fn cancel_workflow(args: &WorkflowArgs, repo: &Path, state: &Path) -> ExitCode {
    use marion_supervisor::{courier, socket};
    let sock = socket::socket_paths(state, &socket::project_root(repo), socket::own_uid());
    let wf_id = marion_core::workflow::WorkflowId(args.rest[0].clone());
    match courier::workflow_cancel(
        &sock,
        marion_core::proto::params::WorkflowCancelParams {
            wf_id: wf_id.clone(),
            force: args.force,
        },
    ) {
        Ok(r) => {
            for n in &r.nodes {
                let how = if n.forced { "killed" } else { "cancelled" };
                out!("{how} {}", n.agent_id.0);
            }
            err!(
                "marion: workflow {} is cancelled; it launches nothing more",
                wf_id.0
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            err!("marion: {e}");
            ExitCode::FAILURE
        }
    }
}

/// A file's check, and on success what it runs.
fn describe_file(repo: &Path, path: &Path, say: &mut dyn FnMut(String)) -> ExitCode {
    // A repository's file is checked against its own tree, whatever directory this runs in.
    let own = workflow_file::workflow_tree(path);
    let tree = own.as_deref().unwrap_or(repo);
    match workflow_file::check(tree, path) {
        Ok((text, workflow)) => {
            say(format!(
                "{}  {}  sha256 {}",
                workflow.name,
                path.display(),
                marion_supervisor::inbox::sha256_hex(text.as_bytes())
            ));
            for line in workflow_file::describe(&workflow) {
                say(format!("  {line}"));
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            err!("marion: {e}");
            ExitCode::FAILURE
        }
    }
}

/// **A built-in, which has no file to open**: its text, for the operator to copy into a file of
/// their own, after what it runs as TOML comments, so the whole output is a workflow file
/// (`marion workflow show swe > ~/.config/marion/workflows/swe.toml`). Its text is printed even
/// where this tree lacks the agent types it needs, since copying it is how one starts.
fn show_builtin(
    repo: &Path,
    found: &workflow_file::Found,
    say: &mut dyn FnMut(String),
) -> ExitCode {
    let Some(text) = workflow_file::builtin(&found.name) else {
        return ExitCode::FAILURE;
    };
    say(format!("# {}  {}", found.name, found.whence()));
    match workflow_file::check_found(repo, found) {
        Ok((_, workflow)) => {
            for line in workflow_file::describe(&workflow) {
                say(format!("#   {line}"));
            }
        }
        Err(e) => {
            for line in short(&e).lines() {
                say(format!("#   {line}"));
            }
        }
    }
    say(String::new());
    // A line at a time: one `say` of several lines marks each break as a continuation.
    for line in text.trim_end().lines() {
        say(line.to_string());
    }
    ExitCode::SUCCESS
}

/// An error's own sentence, without the path a listing already shows.
fn short(e: &LoadError) -> String {
    match e {
        LoadError::Invalid { error, .. } => error.to_string(),
        LoadError::Read { why, .. } => why.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(words: &[&str]) -> Vec<String> {
        std::iter::once("workflow")
            .chain(words.iter().copied())
            .map(String::from)
            .collect()
    }

    fn output(args: &WorkflowArgs, repo: &Path, user: &Path) -> (ExitCode, String) {
        let mut out = Vec::new();
        let code = run(args, repo, Some(user), &mut out);
        (code, String::from_utf8(out).unwrap())
    }

    /// **`list` names each workflow once with where it lives and whether it may run; `show` and
    /// `check` say what it runs** — and a file that is not a workflow is refused by key path.
    #[test]
    fn list_show_and_check_say_what_each_workflow_runs() {
        let dir = marion_testsupport::scratch("wf-cli");
        let (repo, user) = (dir.join("repo"), dir.join("user"));
        let wf = "schema = 1\nname = \"plan\"\n[[step]]\nid = \"a\"\nkind = \"agent\"\non = \"claude\"\nprompt = \"p\"\n";
        std::fs::create_dir_all(workflow_file::repo_dir(&repo)).unwrap();
        std::fs::create_dir_all(&user).unwrap();
        std::fs::write(workflow_file::repo_dir(&repo).join("plan.toml"), wf).unwrap();
        std::fs::write(user.join("mine.toml"), wf.replace("\"plan\"", "\"mine\"")).unwrap();
        std::fs::write(
            workflow_file::repo_dir(&repo).join("broken.toml"),
            "schema = 7\nname = \"broken\"\n",
        )
        .unwrap();

        let (code, listed) = output(&parse(&argv(&["list"])).unwrap(), &repo, &user);
        assert_eq!(code, ExitCode::SUCCESS);
        let lines: Vec<&str> = listed.lines().collect();
        assert_eq!(lines.len(), 4, "{listed}");
        assert!(
            lines[0].starts_with("broken")
                && lines[0].contains(" invalid ")
                && lines[0].contains(" — schema"),
            "{listed}"
        );
        assert!(
            lines[1].starts_with("mine") && lines[1].contains("yours"),
            "{listed}"
        );
        assert!(
            lines[2].starts_with("plan") && lines[2].contains("repo"),
            "{listed}"
        );

        assert_eq!(
            lines[3],
            "swe              built-in invalid                marion's built-in swe — step[0].on: \
             no agent type is named `planner`, `coder`, `reviewer`",
            "{listed}"
        );

        let (code, shown) = output(&parse(&argv(&["show", "plan"])).unwrap(), &repo, &user);
        assert_eq!(code, ExitCode::SUCCESS);
        assert!(shown.contains("step 1 a: agent on claude"), "{shown}");
        let broken = workflow_file::repo_dir(&repo).join("broken.toml");
        let (code, _) = output(
            &parse(&argv(&["check", &broken.display().to_string()])).unwrap(),
            &repo,
            &user,
        );
        assert_eq!(code, ExitCode::FAILURE);
        for bad in [&["list", "x"][..], &["show"], &["run"], &["status"], &[]] {
            assert!(parse(&argv(bad)).is_err(), "{bad:?}");
        }
        assert_eq!(parse(&argv(&["status", "wf-1"])).unwrap().rest, ["wf-1"]);
    }

    /// **A closed run's last line is what it spent against its budget**, in `workflow status`'s
    /// words, and a run with no step node read says nothing it cannot know.
    #[test]
    fn a_closed_run_ends_with_its_spend() {
        use marion_core::workflow::{Outcome, StepRow, StepVerdict, WorkflowId, WorkflowResult};
        let wf = WorkflowId("wf-1".into());
        let result = WorkflowResult {
            wf_id: wf.clone(),
            name: "swe".into(),
            outcome: Outcome::Succeeded,
            steps: vec![StepRow {
                id: "plan".into(),
                kind: "agent".into(),
                verdict: Some(StepVerdict::Succeeded),
                nodes: vec![],
                branch: None,
                note: None,
                work: None,
            }],
        };
        let step = marion_core::proto::NodeSummary {
            spent_usd: Some(marion_core::price::Usd::from_micros(420_000)),
            spent_basis: Some(marion_core::price::Basis::Listed),
            run: None,
            widened: vec![],
            budget: None,
            changed: None,
            agent_id: marion_core::contract::AgentId("019f-a".into()),
            parent_id: None,
            name: None,
            agent_type: "planner".into(),
            harness: marion_core::harness::Harness::ALL[0],
            harness_version: None,
            depth: 0,
            state: marion_core::node::NodeState::Exited(marion_core::contract::ExitStatus::Ok),
            reap_state: marion_core::node::ReapState::Live,
            timeout: marion_core::encoding::Duration::from_secs(60),
            pane: false,
            started_at: None,
            ended_at: None,
            tokens: Some(1000),
            attention: None,
            endpoint: None,
            race: None,
            cancel: None,
            review_of: None,
            review: None,
            workflow: Some(marion_core::proto::model::WorkflowBadge {
                wf_id: wf,
                step: 0,
                round: 0,
                verdict: None,
                closed: Some(Outcome::Succeeded),
                name: "swe".into(),
                steps: 1,
                step_id: "plan".into(),
                budget_usd: Some(marion_core::price::Usd::from_micros(5_000_000)),
            }),
        };
        let now = std::time::SystemTime::now();
        let text = closing(&result, std::slice::from_ref(&step), now);
        assert!(text.starts_with(&result.scoreboard()), "{text}");
        assert!(
            text.ends_with("\nworkflow swe: budget $0.42 of $5.00"),
            "{text}"
        );
        assert_eq!(closing(&result, &[], now), result.scoreboard());
    }

    /// **`run` takes a budget and a clock of its own**, read as every `--budget-usd` and as a
    /// workflow's `wall` are, and no other verb takes them.
    #[test]
    fn run_takes_a_budget_and_a_wall_clock() {
        let a = parse(&argv(&["run", "swe", "--budget-usd", "$5", "--wall=1h30m"])).unwrap();
        assert_eq!(
            (a.budget_usd, a.wall_secs),
            (
                Some(marion_core::price::Usd::from_micros(5_000_000)),
                Some(5400)
            )
        );
        let bare = parse(&argv(&["run", "swe"])).unwrap();
        assert_eq!((bare.budget_usd, bare.wall_secs), (None, None));
        for bad in [
            &["run", "swe", "--budget-usd", "0"][..],
            &["run", "swe", "--wall", "soon"],
            &["run", "swe", "--wall", "0m"],
            &["list", "--budget-usd", "5"],
            &["cancel", "wf-1", "--wall", "5m"],
        ] {
            assert!(parse(&argv(bad)).is_err(), "{bad:?}");
        }
    }

    /// **`show` on a built-in prints a file to copy**: what it runs (or what it lacks) as TOML
    /// comments, then its text, so the whole output parses as the same workflow.
    #[test]
    fn show_prints_a_builtin_as_a_file_to_copy() {
        let dir = marion_testsupport::scratch("wf-cli-builtin");
        let (repo, user) = (dir.join("repo"), dir.join("user"));
        std::fs::create_dir_all(&repo).unwrap();
        let show = || output(&parse(&argv(&["show", "swe"])).unwrap(), &repo, &user);
        let (code, shown) = show();
        assert_eq!(code, ExitCode::SUCCESS);
        assert!(
            shown.starts_with("# swe  marion's built-in swe\n#   step[0].on: no agent type"),
            "{shown}"
        );
        let builtin = workflow_file::builtin("swe").unwrap();
        assert!(
            shown.ends_with(&format!("\n{}\n", builtin.trim_end())),
            "{shown}"
        );
        let copied = marion_core::workflow::parse(&shown).expect("the output is a workflow");
        assert_eq!(copied, marion_core::workflow::parse(builtin).unwrap());

        std::fs::create_dir_all(repo.join(".marion")).unwrap();
        std::fs::write(
            repo.join(".marion/agents.toml"),
            "[[agent]]\nname = \"planner\"\nharness = \"claude\"\ndescription = \"p\"\n\
             [[agent]]\nname = \"coder\"\nharness = \"codex\"\ndescription = \"c\"\n\
             [[agent]]\nname = \"reviewer\"\nharness = \"claude\"\ndescription = \"r\"\n",
        )
        .unwrap();
        let (_, shown) = show();
        assert!(
            shown.contains("\n#   step 1 plan: agent on planner (read-only)\n"),
            "{shown}"
        );
        assert!(
            shown.contains("#   step 8 ship2: land gate2 on its branch, when gate2:clean"),
            "{shown}"
        );
    }
}
