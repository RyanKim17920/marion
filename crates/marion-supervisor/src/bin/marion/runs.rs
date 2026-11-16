//! **`marion runs`**: a run is one token budget and one wall clock shared by every agent started
//! into it (`marion run --run <id>`) and everything below those agents — `open` one, `get` one's
//! state, spend and members, `cancel` one.
//!
//! There is no `list`: the supervisor has no method that lists every run, so `open` prints the id
//! a later `get` or `cancel` names.

use marion_supervisor::{err, out};
use std::path::Path;
use std::process::ExitCode;

use marion_core::proto::result::RunGetResult;
use marion_core::runs::RunId;
use marion_supervisor::verbs::sub;

use super::cli::{self, Backend, Exit, Place, Word, Words};

/// What `marion runs` was asked.
#[derive(Debug, Default)]
pub struct RunsArgs {
    pub verb: String,
    /// `get`'s and `cancel`'s run id.
    pub run_id: Option<String>,
    /// `open --budget-tokens <n>`.
    pub budget_tokens: Option<u64>,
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
            Word::Flag("--budget-tokens", v) => {
                let n = words.value("--budget-tokens", v)?;
                args.budget_tokens =
                    Some(positive("--budget-tokens", &n, "a positive whole number")?);
                given.push(("--budget-tokens", "open"));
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
        "open" => {
            "usage: marion runs open [--budget-tokens <n>] [--timeout <secs>] [--label <text>]"
        }
        "get" => "usage: marion runs get <run id>",
        sub::CANCEL => "usage: marion runs cancel <run id> [--force]",
        "" => {
            return Err(Exit::Usage(
                "say open, get <run id> or cancel <run id>".into(),
            ));
        }
        other => {
            return Err(Exit::Usage(format!(
                "`{other}` is not a runs verb; try open, get or cancel"
            )));
        }
    };
    if (args.verb == "open") == args.run_id.is_some() {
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
                    budget_tokens: args.budget_tokens,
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

/// `runs get`'s lines: the run, its spend against its budget, its deadline, then one line per
/// member as `marion ls` prints it in a pipe.
pub fn describe(run: &RunGetResult) -> Vec<String> {
    let word = |v: serde_json::Result<serde_json::Value>| {
        v.ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default()
    };
    let mut head = format!(
        "run {}  {}",
        run.run_id.0,
        word(serde_json::to_value(run.state))
    );
    if let Some(label) = &run.label {
        head.push_str(&format!("  {label}"));
    }
    let tokens = match run.budget_tokens {
        Some(budget) => format!("tokens    {} of {budget}", run.spent_tokens),
        None => format!("tokens    {} (no budget)", run.spent_tokens),
    };
    let deadline = match &run.deadline {
        Some(d) => format!("deadline  {}", word(serde_json::to_value(d))),
        None => "deadline  none".to_string(),
    };
    let members = match run.nodes.len() {
        0 => "members   none".to_string(),
        n => format!("members   {n}"),
    };
    let mut lines = vec![head, tokens, deadline, members];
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
            "--budget-tokens",
            "50000",
            "--timeout=600",
            "--label",
            "dag build",
        ]))
        .unwrap();
        assert_eq!(a.verb, "open");
        assert_eq!(
            (a.budget_tokens, a.timeout_secs, a.label.as_deref()),
            (Some(50000), Some(600), Some("dag build"))
        );
        let bare = parse(&argv(&["open"])).unwrap();
        assert_eq!((bare.budget_tokens, bare.timeout_secs), (None, None));
        assert!(usage(&["open", "r-1"]).contains("usage: marion runs open"));
        assert!(usage(&["open", "--budget-tokens", "0"]).contains("positive"));
        assert!(usage(&["open", "--timeout", "soon"]).contains("whole seconds"));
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
        assert!(usage(&["list"]).contains("not a runs verb"));
        assert!(matches!(parse(&argv(&["--help"])), Err(Exit::Help)));
    }

    #[test]
    fn get_prints_state_spend_against_budget_deadline_and_members() {
        let run = RunGetResult {
            run_id: RunId("r-1".into()),
            state: marion_core::runs::RunState::Open,
            label: Some("dag build".into()),
            budget_tokens: Some(50000),
            spent_tokens: 1200,
            deadline: Some(marion_core::encoding::SystemTime::from_unix_millis(0)),
            nodes: vec![],
        };
        assert_eq!(
            describe(&run),
            [
                "run r-1  open  dag build",
                "tokens    1200 of 50000",
                "deadline  1970-01-01T00:00:00.000Z",
                "members   none",
            ]
        );
        let bare = RunGetResult {
            label: None,
            budget_tokens: None,
            deadline: None,
            state: marion_core::runs::RunState::Closed,
            ..run
        };
        assert_eq!(
            describe(&bare)[..3],
            [
                "run r-1  closed",
                "tokens    1200 (no budget)",
                "deadline  none"
            ]
        );
    }
}
