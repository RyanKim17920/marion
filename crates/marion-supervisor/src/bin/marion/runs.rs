//! **`marion runs`**: a run is one dollar budget and one wall clock shared by every agent started
//! into it (`marion run --run <id>`) and everything below those agents — `open` one, `list` them
//! all, `get` one's state, spend and members, `cancel` one.

use marion_supervisor::{err, out};
use std::path::Path;
use std::process::ExitCode;

use marion_core::proto::result::{RunGetResult, RunSummary};
use marion_core::runs::RunId;
use marion_supervisor::verbs::sub;

use super::cli::{self, Backend, Exit, Place, Word, Words};

/// What `marion runs` was asked.
#[derive(Debug, Default)]
pub struct RunsArgs {
    pub verb: String,
    /// `get`'s and `cancel`'s run id.
    pub run_id: Option<String>,
    /// `open --budget-usd <n>`.
    pub budget_usd: Option<marion_core::price::Usd>,
    /// `open --timeout <secs>`.
    pub timeout_secs: Option<u64>,
    /// `open --label <text>`.
    pub label: Option<String>,
    /// `cancel --force`: kill the run's members now.
    pub force: bool,
    pub place: Place,
    pub backend: Backend,
}

/// A whole number above zero for `flag`, or the refusal naming it.
fn positive(flag: &str, n: &str, what: &str) -> Result<u64, Exit> {
    n.parse()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| Exit::Usage(format!("{flag} takes {what}, not `{n}`")))
}

pub fn parse(argv: &[String]) -> Result<RunsArgs, Exit> {
    let mut words = Words::after_verb(argv);
    let mut args = RunsArgs {
        backend: Backend::from_env(),
        ..RunsArgs::default()
    };
    // Each flag with the one verb it belongs to, so a flag given to another verb is refused
    // rather than ignored.
    let mut given: Vec<(&str, &str)> = Vec::new();
    while let Some(word) = words.next()? {
        match word {
            Word::Flag(f, v) if args.place.take(f, v, &mut words)? => {}
            Word::Flag(f, v) if args.backend.take(f, v, &mut words)? => {}
            Word::Flag("--budget-usd", v) => {
                let n = words.value("--budget-usd", v)?;
                args.budget_usd = Some(cli::dollars("--budget-usd", &n)?);
                given.push(("--budget-usd", "open"));
            }
            Word::Flag("--timeout", v) => {
                let n = words.value("--timeout", v)?;
                args.timeout_secs = Some(positive("--timeout", &n, "whole seconds above zero")?);
                given.push(("--timeout", "open"));
            }
            Word::Flag("--label", v) => {
                args.label = Some(words.value("--label", v)?);
                given.push(("--label", "open"));
            }
            Word::Flag("--force", v) => {
                args.force = cli::switch("--force", v)?;
                given.push(("--force", sub::CANCEL));
            }
            Word::Flag(f, _) => return Err(cli::unknown(f)),
            Word::Plain(w) if args.verb.is_empty() => args.verb = w.to_string(),
            Word::Plain(w) if args.run_id.is_none() => args.run_id = Some(w.to_string()),
            Word::Plain(extra) => return Err(Exit::Usage(format!("unexpected `{extra}`"))),
        }
    }
    let usage = match args.verb.as_str() {
        "open" => "usage: marion runs open [--budget-usd <n>] [--timeout <secs>] [--label <text>]",
        "list" => "usage: marion runs list",
        "get" => "usage: marion runs get <run id>",
        sub::CANCEL => "usage: marion runs cancel <run id> [--force]",
        "" => {
            return Err(Exit::Usage(
                "say open, list, get <run id> or cancel <run id>".into(),
            ));
        }
        other => {
            return Err(Exit::Usage(format!(
                "`{other}` is not a runs verb; try open, list, get or cancel"
            )));
        }
    };
    let names_a_run = matches!(args.verb.as_str(), "get" | sub::CANCEL);
    if names_a_run != args.run_id.is_some() {
        return Err(Exit::Usage(usage.into()));
    }
    if let Some((flag, verb)) = given.iter().find(|(_, verb)| *verb != args.verb) {
        return Err(Exit::Usage(format!("{flag} is for `marion runs {verb}`")));
    }
    Ok(args)
}

pub fn main(argv: &[String]) -> Result<ExitCode, Exit> {
    let args = parse(argv)?;
    let Some((repo, state)) = super::resolve_project(&args.place) else {
        return Ok(ExitCode::FAILURE);
    };
    Ok(runs(&args, &repo, &state).unwrap_or_else(|code| code))
}

/// The verb, on this project's supervisor — started where none is listening, since a run lives
/// in its journal and a fresh supervisor reads it back.
fn runs(args: &RunsArgs, repo: &Path, state: &Path) -> Result<ExitCode, ExitCode> {
    use marion_core::proto::params::{RunCancelParams, RunOpenParams};
    use marion_supervisor::courier;
    let (sock, _held) = super::held_supervisor(repo, state, &args.backend)?;
    let refused = |e: marion_supervisor::spawn::SpawnError| {
        err!("marion: {e}");
        ExitCode::FAILURE
    };
    let run_id = RunId(args.run_id.clone().unwrap_or_default());
    match args.verb.as_str() {
        "open" => {
            let opened = courier::run_open(
                &sock,
                RunOpenParams {
                    budget_usd: args.budget_usd,
                    timeout_secs: args.timeout_secs,
                    label: args.label.clone(),
                },
            )
            .map_err(refused)?;
            out!("{}", opened.run_id.0);
            err!(
                "marion: run {} is open; `marion run <type> --run {} --prompt <text>` starts an \
                 agent in it",
                opened.run_id.0,
                opened.run_id.0
            );
        }
        "list" => {
            let listed = courier::run_list(&sock).map_err(refused)?;
            if listed.runs.is_empty() {
                err!(
                    "marion: no run has been opened in this project; `marion runs open` opens one"
                );
            }
            for run in &listed.runs {
                out!(
                    "{}",
                    marion_supervisor::printable::printable(&list_line(run))
                );
            }
        }
        "get" => {
            let run = courier::run_get(&sock, &run_id).map_err(refused)?;
            for line in describe(&run) {
                out!("{}", marion_supervisor::printable::printable(&line));
            }
        }
        _ => {
            let r = courier::run_cancel(
                &sock,
                RunCancelParams {
                    run_id: run_id.clone(),
                    force: args.force,
                },
            )
            .map_err(refused)?;
            for n in &r.nodes {
                let how = if n.forced { "killed" } else { "cancelled" };
                out!("{how} {}", n.agent_id.0);
            }
            err!(
                "marion: run {} is closed; it takes no agent from now on",
                r.run_id.0
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// A wire word (a state, a timestamp) as the protocol spells it.
fn word<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

/// Dollars spent against a budget, or against none.
fn spend(spent: marion_core::price::Usd, budget: Option<marion_core::price::Usd>) -> String {
    match budget {
        Some(budget) => format!("{spent} of {budget}"),
        None => format!("{spent} (no budget)"),
    }
}

/// `runs list`'s line for one run: id, state, spend against its budget, members, label.
pub fn list_line(run: &RunSummary) -> String {
    let mut line = format!(
        "{}  {}  spent {}  {} {}",
        run.run_id.0,
        word(&run.state),
        spend(run.spent_usd, run.budget_usd),
        run.nodes,
        if run.nodes == 1 { "agent" } else { "agents" }
    );
    if let Some(label) = &run.label {
        line.push_str(&format!("  {label}"));
    }
    line
}

/// `runs get`'s lines: the run, its spend against its budget, its deadline, then one line per
/// member as `marion ls` prints it in a pipe.
pub fn describe(run: &RunGetResult) -> Vec<String> {
    let mut head = format!("run {}  {}", run.run_id.0, word(&run.state));
    if let Some(label) = &run.label {
        head.push_str(&format!("  {label}"));
    }
    let spent = format!("spent     {}", spend(run.spent_usd, run.budget_usd));
    let deadline = match &run.deadline {
        Some(d) => format!("deadline  {}", word(d)),
        None => "deadline  none".to_string(),
    };
    let members = match run.nodes.len() {
        0 => "members   none".to_string(),
        n => format!("members   {n}"),
    };
    let mut lines = vec![head, spent, deadline, members];
    lines.extend(
        run.nodes
            .iter()
            .map(|n| format!("  {}", marion_supervisor::tree::list_line(n))),
    );
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usd(micros: u64) -> marion_core::price::Usd {
        marion_core::price::Usd::from_micros(micros)
    }

    fn argv(words: &[&str]) -> Vec<String> {
        std::iter::once("runs")
            .chain(words.iter().copied())
            .map(String::from)
            .collect()
    }

    fn usage(words: &[&str]) -> String {
        match parse(&argv(words)) {
            Err(Exit::Usage(why)) => why,
            other => panic!("{words:?} parsed: {other:?}"),
        }
    }

    #[test]
    fn open_takes_a_budget_a_timeout_and_a_label() {
        let a = parse(&argv(&[
            "open",
            "--budget-usd",
            "$12.5",
            "--timeout=600",
            "--label",
            "dag build",
        ]))
        .unwrap();
        assert_eq!(a.verb, "open");
        assert_eq!(
            (a.budget_usd, a.timeout_secs, a.label.as_deref()),
            (Some(usd(12_500_000)), Some(600), Some("dag build"))
        );
        let bare = parse(&argv(&["open"])).unwrap();
        assert_eq!((bare.budget_usd, bare.timeout_secs), (None, None));
        assert!(usage(&["open", "r-1"]).contains("usage: marion runs open"));
        assert!(usage(&["open", "--budget-usd", "0"]).contains("positive"));
        assert!(usage(&["open", "--budget-usd", "50k"]).contains("US dollars"));
        assert!(usage(&["open", "--timeout", "soon"]).contains("whole seconds"));
    }

    /// `list` names no run, and prints one line per run: id, state, spend, members, label.
    #[test]
    fn list_names_no_run_and_prints_one_line_per_run() {
        assert_eq!(parse(&argv(&["list"])).unwrap().verb, "list");
        assert!(usage(&["list", "r-1"]).contains("usage: marion runs list"));
        let run = RunSummary {
            run_id: RunId("r-1".into()),
            state: marion_core::runs::RunState::Open,
            label: Some("dag build".into()),
            budget_usd: Some(usd(50_000_000)),
            spent_usd: usd(1_200_000),
            deadline: None,
            nodes: 2,
        };
        assert_eq!(
            list_line(&run),
            "r-1  open  spent $1.20 of $50.00  2 agents  dag build"
        );
        let bare = RunSummary {
            label: None,
            budget_usd: None,
            nodes: 1,
            state: marion_core::runs::RunState::Closed,
            ..run
        };
        assert_eq!(
            list_line(&bare),
            "r-1  closed  spent $1.20 (no budget)  1 agent"
        );
    }

    #[test]
    fn get_and_cancel_name_one_run() {
        let g = parse(&argv(&["get", "r-1"])).unwrap();
        assert_eq!((g.verb.as_str(), g.run_id.as_deref()), ("get", Some("r-1")));
        let c = parse(&argv(&["cancel", "r-1", "--force"])).unwrap();
        assert!(c.force && c.run_id.as_deref() == Some("r-1"));
        assert!(!parse(&argv(&["cancel", "r-1"])).unwrap().force);
        assert!(usage(&["get"]).contains("usage: marion runs get"));
        assert!(usage(&["cancel"]).contains("usage: marion runs cancel"));
        assert!(usage(&["get", "r-1", "r-2"]).contains("unexpected `r-2`"));
    }

    /// A flag given to a verb it does not belong to is refused, naming the verb that takes it.
    #[test]
    fn a_flag_on_the_wrong_verb_is_refused_by_name() {
        assert!(usage(&["get", "r-1", "--force"]).contains("--force is for `marion runs cancel`"));
        assert!(usage(&["cancel", "r-1", "--label", "x"]).contains("is for `marion runs open`"));
        assert!(usage(&["open", "--force"]).contains("is for `marion runs cancel`"));
        assert!(usage(&["get", "r-1", "--frobnicate"]).contains("unknown option"));
        assert!(usage(&[]).contains("say open"));
        assert!(usage(&["lst"]).contains("not a runs verb"));
        assert!(usage(&["list", "--force"]).contains("is for `marion runs cancel`"));
        assert!(matches!(parse(&argv(&["--help"])), Err(Exit::Help)));
    }

    #[test]
    fn get_prints_state_spend_against_budget_deadline_and_members() {
        let run = RunGetResult {
            run_id: RunId("r-1".into()),
            state: marion_core::runs::RunState::Open,
            label: Some("dag build".into()),
            budget_usd: Some(usd(50_000_000)),
            spent_usd: usd(1_200_000),
            deadline: Some(marion_core::encoding::SystemTime::from_unix_millis(0)),
            nodes: vec![],
        };
        assert_eq!(
            describe(&run),
            [
                "run r-1  open  dag build",
                "spent     $1.20 of $50.00",
                "deadline  1970-01-01T00:00:00.000Z",
                "members   none",
            ]
        );
        let bare = RunGetResult {
            label: None,
            budget_usd: None,
            deadline: None,
            state: marion_core::runs::RunState::Closed,
            ..run
        };
        assert_eq!(
            describe(&bare)[..3],
            [
                "run r-1  closed",
                "spent     $1.20 (no budget)",
                "deadline  none"
            ]
        );
    }
}
