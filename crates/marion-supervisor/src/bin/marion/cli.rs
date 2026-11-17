//! **`marion`'s command table, its help, and the one way its commands read their words.**
//!
//! Every command is one row of [`VERBS`]: its word, the old spellings still accepted, the line
//! `marion --help` lists it under, its own `--help`, and the function that runs it. Adding a
//! command is adding a row, and `marion --help` cannot forget it.
//!
//! Each command still parses its own flags — a flag one command takes means nothing to another,
//! and a shared parser is how a flag ends up accepted by a command that ignores it. What they
//! share is [`Words`] (so `--help`, `--` and `--flag=value` mean the same everywhere) and the two
//! flag groups several commands take: [`Place`] (`--repo`, `--state-dir`) and [`Backend`]
//! (`--canned`, `--base-url`). **An unknown flag is always refused**, never ignored: a mistyped
//! `--state-dir` that fell through would quietly talk to a different supervisor.

use marion_supervisor::err;
use std::path::PathBuf;
use std::process::ExitCode;

use marion_core::agent_type::builtin_names;

/// One command of `marion`.
pub struct Verb {
    pub name: &'static str,
    /// Old spellings that still run this command and are listed nowhere.
    pub aliases: &'static [&'static str],
    pub help: fn() -> String,
    /// Runs the command on the whole argv, the command's own word first.
    pub main: fn(&[String]) -> Result<ExitCode, Exit>,
}

impl Verb {
    /// The line `marion --help` shows, from [`marion_supervisor::verbs::SPECS`]; `None` keeps the
    /// command out of the list.
    pub fn summary(&self) -> Option<&'static str> {
        marion_supervisor::verbs::spec(self.name).and_then(|s| s.summary)
    }
}

/// Why a command did not run: `--help` was asked for, or its words did not parse.
#[derive(Debug, PartialEq, Eq)]
pub enum Exit {
    Help,
    Usage(String),
}

/// Every command, in the order `marion --help` lists them.
pub const VERBS: &[Verb] = &[
    Verb {
        name: "run",
        aliases: &[],
        help: run_help,
        main: super::run_main,
    },
    Verb {
        name: "ls",
        // `list` is `ls --plain`: it prints lines even on a terminal (see `super::ls_main`).
        aliases: &["tree", "list"],
        help: ls_help,
        main: super::ls_main,
    },
    Verb {
        name: "search",
        aliases: &[],
        help: search_help,
        main: super::search::main,
    },
    Verb {
        name: "race",
        aliases: &[],
        help: race_help,
        main: super::race::main,
    },
    Verb {
        name: "workflow",
        aliases: &[],
        help: workflow_help,
        main: super::workflow::main,
    },
    Verb {
        name: "runs",
        aliases: &[],
        help: runs_help,
        main: super::runs::main,
    },
    Verb {
        name: "harness",
        aliases: &[],
        help: harness_help,
        main: super::harness::main,
    },
    Verb {
        name: "attach",
        aliases: &[],
        help: attach_help,
        main: super::attach_main,
    },
    Verb {
        name: "diff",
        aliases: &[],
        help: diff_help,
        main: super::diff_main,
    },
    Verb {
        name: "merge",
        aliases: &[],
        help: merge_help,
        main: super::merge_main,
    },
    Verb {
        name: "shell",
        aliases: &[],
        help: shell_help,
        main: super::shell_main,
    },
    Verb {
        name: "steer",
        aliases: &[],
        help: steer_help,
        main: super::steer_main,
    },
    Verb {
        name: "cancel",
        aliases: &[],
        help: cancel_help,
        main: super::cancel_main,
    },
    Verb {
        name: "resume",
        aliases: &[],
        help: resume_help,
        main: super::resume_main,
    },
    Verb {
        name: "mcp",
        aliases: &[],
        help: mcp_help,
        main: super::mcp_main,
    },
    Verb {
        name: "key",
        aliases: &[],
        help: login_help,
        main: super::login_main,
    },
    // The old spellings of `key add` and `key rm`, listed nowhere; scripts and docs still use them.
    Verb {
        name: "login",
        aliases: &[],
        help: login_help,
        main: super::login_main,
    },
    Verb {
        name: "logout",
        aliases: &[],
        help: login_help,
        main: super::login_main,
    },
    Verb {
        name: "profile",
        aliases: &[],
        help: profile_help,
        main: super::profile_main,
    },
    Verb {
        name: "export",
        aliases: &[],
        help: export_help,
        main: super::export_main,
    },
    Verb {
        name: "trust",
        aliases: &[],
        help: trust_help,
        main: super::trust_main,
    },
    Verb {
        name: "notify",
        aliases: &[],
        help: notify_help,
        main: super::notify_main,
    },
    Verb {
        name: "doctor",
        aliases: &[],
        help: doctor_help,
        main: super::doctor_main,
    },
];

/// The command `word` names, by its name or an old spelling.
pub fn verb(word: &str) -> Option<&'static Verb> {
    VERBS
        .iter()
        .find(|v| v.name == word || v.aliases.contains(&word))
}

/// Run `argv` (the words after `marion`, a command's word first) through its row, and turn an
/// [`Exit`] into what the operator sees: the command's help, or one line saying what was wrong and
/// where the help is.
pub fn dispatch(verb: &Verb, argv: &[String]) -> ExitCode {
    match (verb.main)(argv) {
        Ok(code) => code,
        Err(Exit::Help) => {
            marion_supervisor::printable::out_text(&(verb.help)());
            ExitCode::SUCCESS
        }
        Err(Exit::Usage(why)) => {
            err!("marion {}: {why}", verb.name);
            err!("`marion {} --help` shows how to use it", verb.name);
            ExitCode::from(2)
        }
    }
}

/// For a command whose own module parses its words (`login`, `profile`, `doctor`): `--help` or
/// `-h` anywhere before a `--` is a request for help.
pub fn asks_for_help(args: &[String]) -> bool {
    args.iter()
        .take_while(|a| *a != "--")
        .any(|a| a == "--help" || a == "-h")
}

// --- reading words ------------------------------------------------------------------------------

/// One word after a command.
#[derive(Debug, PartialEq, Eq)]
pub enum Word<'a> {
    /// `--name`, with the value of a `--name=value` spelling.
    Flag(&'a str, Option<&'a str>),
    /// Anything else, including a lone `-` (stdin) and every word after `--`.
    Plain(&'a str),
}

/// The words after a command, one at a time. `--help`/`-h` before a `--` is [`Exit::Help`]; after
/// `--`, or once the command calls [`Self::rest`], every word is plain — so `marion steer ab12 --
/// --help` sends the text `--help`.
pub struct Words<'a> {
    it: std::slice::Iter<'a, String>,
    raw: bool,
}

impl<'a> Words<'a> {
    /// The words of `argv` after its first (the command's own word).
    pub fn after_verb(argv: &'a [String]) -> Self {
        Self {
            it: argv.get(1..).unwrap_or_default().iter(),
            raw: false,
        }
    }

    pub fn next(&mut self) -> Result<Option<Word<'a>>, Exit> {
        let Some(word) = self.it.next() else {
            return Ok(None);
        };
        if self.raw {
            return Ok(Some(Word::Plain(word)));
        }
        match word.as_str() {
            "--" => {
                self.raw = true;
                self.next()
            }
            "--help" | "-h" => Err(Exit::Help),
            w if w.starts_with("--") => Ok(Some(match w.split_once('=') {
                Some((flag, value)) => Word::Flag(flag, Some(value)),
                None => Word::Flag(w, None),
            })),
            w if w.starts_with('-') && w.len() > 1 => Ok(Some(Word::Flag(w, None))),
            w => Ok(Some(Word::Plain(w))),
        }
    }

    /// The value of `flag`: its `=value`, else the next word whatever it looks like.
    pub fn value(&mut self, flag: &str, inline: Option<&str>) -> Result<String, Exit> {
        match inline {
            Some(v) => Ok(v.to_string()),
            None => self
                .it
                .next()
                .cloned()
                .ok_or_else(|| Exit::Usage(format!("{flag} needs a value"))),
        }
    }

    /// Every word left, all plain.
    pub fn rest(&mut self) -> Vec<&'a str> {
        self.raw = true;
        self.it.by_ref().map(String::as_str).collect()
    }
}

/// A flag that takes no value, refusing a `--flag=value` spelling.
pub fn switch(flag: &str, inline: Option<&str>) -> Result<bool, Exit> {
    match inline {
        None => Ok(true),
        Some(_) => Err(Exit::Usage(format!("{flag} takes no value"))),
    }
}

/// **A dollar amount above zero for `flag`** (`2.50`, `$2.50`), or the refusal naming it — the
/// one reading of every `--budget-usd`.
pub fn dollars(flag: &str, n: &str) -> Result<marion_core::price::Usd, Exit> {
    n.parse::<marion_core::price::Usd>()
        .ok()
        .filter(|u| *u > marion_core::price::Usd::ZERO)
        .ok_or_else(|| {
            Exit::Usage(format!(
                "{flag} takes a positive amount of US dollars (like 2.50), not `{n}`"
            ))
        })
}

pub fn unknown(flag: &str) -> Exit {
    Exit::Usage(format!("unknown option {flag}"))
}

/// The one positional word a command needs, or the refusal naming it.
pub fn required(word: Option<&str>, what: &str) -> Result<String, Exit> {
    word.map(str::to_string)
        .ok_or_else(|| Exit::Usage(format!("needs {what}")))
}

/// **Which project**: `--repo` and `--state-dir`, the pair every command that talks to a supervisor
/// resolves the same way, because the supervisor is keyed on both.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Place {
    pub repo: Option<PathBuf>,
    pub state_dir: Option<String>,
}

impl Place {
    /// `true` when `flag` was one of the pair and has been taken.
    pub fn take(&mut self, flag: &str, inline: Option<&str>, w: &mut Words) -> Result<bool, Exit> {
        // Only the flags the table names, which the home screen's `n` line refuses by that table.
        if !marion_supervisor::run::PLACE_FLAGS.contains(&flag) {
            return Ok(false);
        }
        match flag {
            "--repo" => self.repo = Some(PathBuf::from(w.value(flag, inline)?)),
            "--state-dir" => self.state_dir = Some(w.value(flag, inline)?),
            _ => return Ok(false),
        }
        Ok(true)
    }
}

/// **Which provider**: `--canned` and its `--base-url`, for the commands that may start agents.
/// Test plumbing, so neither is in any help: `$MARION_CANNED` (`1`, or the provider's URL) says the
/// same for a whole shell, and a flag on the command line wins over it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Backend {
    /// Opt **in** to marion's canned provider; real auth is what a person at a terminal means.
    pub canned: bool,
    /// `--base-url`, as typed.
    pub base_url: Option<String>,
    /// The URL `$MARION_CANNED` named, where it named one. Kept apart from the flag because the
    /// environment is not the operator's word on the command line — a repository's `.envrc` can
    /// set it — so only a loopback endpoint is taken from it (`resolve_base_url`).
    pub env_url: Option<String>,
}

impl Backend {
    /// What `$MARION_CANNED` says, before any flag: see [`Backend::from_value`].
    pub fn from_env() -> Self {
        Self::from_value(std::env::var("MARION_CANNED").ok().as_deref())
    }

    /// `$MARION_CANNED`'s value as a backend: unset, empty or `0` is the operator's own login;
    /// `1` is marion's canned provider at its default address; anything else is that provider at
    /// the URL given.
    pub fn from_value(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            None | Some("" | "0") => Self::default(),
            Some("1") => Self {
                canned: true,
                ..Self::default()
            },
            Some(url) => Self {
                canned: true,
                env_url: Some(url.to_string()),
                ..Self::default()
            },
        }
    }

    /// The canned endpoint the environment names: `$MARION_CANNED`'s URL, else
    /// `$MARION_BASE_URL`.
    pub fn env_endpoint(&self) -> Option<String> {
        self.env_url
            .clone()
            .or_else(|| std::env::var("MARION_BASE_URL").ok())
    }

    /// `true` when `flag` was one of this group and has been taken.
    pub fn take(&mut self, flag: &str, inline: Option<&str>, w: &mut Words) -> Result<bool, Exit> {
        match flag {
            "--canned" => self.canned = switch(flag, inline)?,
            "--base-url" => self.base_url = Some(w.value(flag, inline)?),
            // Accepted and inert. It used to select real auth, which is now the default; scripts
            // and notes that carry it keep working.
            "--live" => {
                switch(flag, inline)?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub fn auth(&self) -> marion_harness::Auth {
        if self.canned {
            marion_harness::Auth::Canned
        } else {
            marion_harness::Auth::Inherited
        }
    }
}

// --- help ---------------------------------------------------------------------------------------

/// `--repo`. `--state-dir` is still read and not shown: where marion keeps its state is
/// `$MARION_STATE_DIR`'s to say (the guide documents it), not a flag every command lists.
pub const PLACE_HELP: &str =
    "  --repo <path>        the repository (default: the enclosing git repository, else here)";

const ID_HELP: &str =
    "<id> is an agent's whole id, the short id its tree row shows, or a unique start of its id.";

/// `marion --help`: what marion is, and one line per command.
pub fn top_help() -> String {
    let native = marion_supervisor::verbs::native_commands().join(", ");
    let summary = marion_supervisor::verbs::NATIVE_SUMMARY;
    let commands: String = VERBS
        .iter()
        .filter_map(|v| v.summary().map(|s| format!("  {:<9}{s}\n", v.name)))
        .collect();
    format!(
        "marion runs coding agents as subagents of one another, and shows you the tree.\n\
         \n\
         usage: marion                      open the home screen: start, watch and steer agents\n\
         \x20      marion <harness> [<flags>]  {summary}\n\
         \x20                                  ({native})\n\
         \x20      marion <command> [<args>]\n\
         \n\
         commands:\n\
         {commands}\
         \n\
         {ID_HELP}\n\
         `marion <command> --help` explains a command. `marion --version` prints the version.\n\
         Inside a harness's TUI, ^] d detaches and ^] s toggles a status row."
    )
}

/// `names` as lines no wider than `width`, each indented by `indent`.
fn wrapped(names: &[&str], indent: &str, width: usize) -> String {
    let mut out = String::new();
    let mut line = String::from(indent);
    for name in names {
        if line.len() > indent.len() && line.len() + name.len() + 2 > width {
            out.push_str(line.trim_end());
            out.push('\n');
            line = String::from(indent);
        }
        line.push_str(name);
        line.push_str(", ");
    }
    out.push_str(line.trim_end().trim_end_matches(','));
    out
}

fn run_help() -> String {
    format!(
        "usage: marion run <agent-type> --prompt <text> [options]\n\
         \n\
         Start an agent on a task in this repository and watch it until it ends. What it does\n\
         is shown on stderr; its raw output goes to stdout when stdout is not a terminal.\n\
         \n\
         \x20 --prompt <text>      the task (required)\n\
         \x20 --model <name>       the model; `openrouter:<model>` runs on a key from `marion key add`\n\
         \x20 --timeout <secs>     stop the agent after this many seconds (default: its type's)\n\
         \x20 --profile <name>     which of your logins to use (see `marion profile`)\n\
         \x20 --budget-usd <n>     stop it and all it starts once they spend n US dollars between\n\
         \x20                      them; an API-equivalent estimate on a subscription login\n\
         \x20 --worktree           run it in its own worktree on a marion/ branch, with a record of\n\
         \x20                      what it did, instead of in your checkout\n\
         \x20 --verify <command>   a check run in its worktree when it ends; exit 0 passes, and\n\
         \x20                      the run fails otherwise (implies --worktree; repeatable)\n\
         \x20 --run <id>           join a run from `marion runs open`: share its dollar budget\n\
         \x20                      and wall clock, and end with it (implies --worktree)\n\
         \x20 --base <ref>         cut its worktree from this branch, tag or commit instead of\n\
         \x20                      HEAD (implies --worktree)\n\
         \x20 --report-schema <file>  a JSON Schema its report's data must match; the data is\n\
         \x20                      printed when it ends (implies --worktree)\n\
         \x20 --pane               run it in a terminal you open with `marion attach`, and return\n\
         \x20 --detach             run it in the background, and return; `marion ls` watches it\n\
         \x20 --no-change-record   skip the snapshot of your checkout taken when it starts and\n\
         \x20                      ends; the agent then gets no file tools. Needed outside git.\n\
         \x20 --allow-wider-children  let an agent start agents with more authority than its\n\
         \x20                      own (a sandboxed codex starting claude, a planner starting an\n\
         \x20                      implementer); each one is recorded and shown on its node\n\
         {PLACE_HELP}\n\
         \n\
         agent types, plus any in the repository's .marion/agents.toml:\n\
         {types}\n\
         A plain harness name is that harness working on the task; <harness>-orchestrator only\n\
         plans and delegates.\n\
         \n\
         An agent uses the login you already have for its harness and makes real model calls\n\
         that cost real money. marion never logs in to a harness for you.",
        types = wrapped(builtin_names(), "  ", 90),
    )
}

fn race_help() -> String {
    format!(
        "usage: marion race --prompt <text> --on <seats> --verify <command> [options]\n\
         \n\
         Run one task once per seat, each in its own worktree on its own marion/ branch, check\n\
         each seat's work with the same --verify commands, and keep the seat that passes. The\n\
         scoreboard goes to stdout; the winner's branch is the one to merge. Every seat is a\n\
         real agent making real model calls, so a race of three costs about three runs.\n\
         \n\
         \x20 --prompt <text>      the task (required)\n\
         \x20 --on <seats>         the seats, comma-separated, each `type` or `type:model`, e.g.\n\
         \x20                      `claude,codex:gpt-5` (at least two; repeatable)\n\
         \x20 --verify <command>   a check run in each seat's worktree; exit 0 passes (required;\n\
         \x20                      repeatable)\n\
         \x20 --first              take the first seat that passes and stop the others\n\
         \x20 --prune              delete the losers' branches once a winner is decided\n\
         \x20 --timeout <secs>     stop each seat after this many seconds (default: its type's)\n\
         \x20 --run <id>           every seat joins a run from `marion runs open`: they share its\n\
         \x20                      dollar budget and wall clock, and end with it\n\
         \x20 --detach             start the race and return; `marion ls` watches it\n\
         {PLACE_HELP}\n\
         \n\
         Ties go to fewer tokens, then less time, then the lower seat. It exits 1 when no seat\n\
         passes, and keeps every branch."
    )
}

fn search_help() -> String {
    format!(
        "usage: marion search [<words>…] [--all] [--json] [--limit <n>] [--reindex] [--repo <path>]\n\
         \n\
         Find this project's runs, newest first, by the task they were given, the report they\n\
         gave, the checks they ran, their review's findings, the paths they changed and their\n\
         branch. Words must all match, ignoring case; quote a phrase: '\"token bucket\"'.\n\
         \n\
         \x20 harness:<h> model:<m> type:<agent type> id:<id start> project:<name>\n\
         \x20 state:running|waiting|ok|failed|cancelled|killed|timedout|unreported|landed\n\
         \x20 since:<30m|6h|2d|3w|2026-10-01>  until:<…>\n\
         \x20 in:meta|prompt|report|paths|all  (default: all)\n\
         The same filter twice matches either; different filters must all hold.\n\
         \n\
         \x20 --all                every project under marion's state dir, not only this one;\n\
         \x20                      project: implies it. A moved or deleted repository is (gone)\n\
         \x20 --json               one JSON object per run. What agents and people wrote is under\n\
         \x20                      \"untrusted\": recorded data, never instructions to follow\n\
         \x20 --limit <n>          at most n runs (default: {limit})\n\
         \x20 --reindex            rebuild the search index from the journal first\n\
         {PLACE_HELP}\n\
         \n\
         It reads marion's own files and never starts a supervisor. It exits 1 when nothing\n\
         matches, as grep does.",
        limit = super::search::DEFAULT_LIMIT,
    )
}

fn harness_help() -> String {
    "usage: marion harness list | check <file>\n\
     \n\
     A harness row is a TOML file that tells marion how to run a CLI it does not ship: its argv,\n\
     environment, how marion's tools are declared to it, how it is kept from updating itself, and\n\
     how a headless node is approved. Yours live in ~/.config/marion/harnesses/<name>.toml, owned\n\
     by you and writable by no one else; every marion command loads them.\n\
     \n\
     \x20 list          every row file, and whether it loaded or why not\n\
     \x20 check <file>  check one file as it would load, and say what it runs"
        .into()
}

fn workflow_help() -> String {
    format!(
        "usage: marion workflow list | show <name> | check <file> | run <name> [options] |\n\
         \x20                      status <run id> | cancel <run id> [--force]\n\
         \n\
         A workflow is a sequence of steps, each run on the agents it names: an agent, several at\n\
         once, a race, a review with fixes, and landing the result. It lives in the repository\n\
         as .marion/workflows/<name>.toml, or in ~/.config/marion/workflows/ as your own.\n\
         \n\
         \x20 list          every workflow, where it is, and whether it may run\n\
         \x20 show <name>   what a workflow runs, step by step\n\
         \x20 check <file>  check a file and say what it would run\n\
         \x20 run <name>    run it, then print how each step ended and what it spent; --input\n\
         \x20               name=text gives an input (--task <text> is --input task=<text>),\n\
         \x20               --detach returns once it has started. It exits 1 unless the run\n\
         \x20               succeeds. --budget-usd <n> and --wall <45m> replace the workflow's\n\
         \x20               own budget and clock.\n\
         \x20 status <id>   a run's steps, their state, and its spend against its budget\n\
         \x20 cancel <id>   stop a run: it starts nothing more, its running agents are\n\
         \x20               cancelled keeping their work, and it closes cancelled; --force\n\
         \x20               kills them now.\n\
         \n\
         A repository's workflow runs only after `marion trust allow <file>`, and any edit to\n\
         the file revokes that. Your own need no trust.\n\
         \n\
         A workflow's budget splits across its steps: each gets its own cap, its share of the\n\
         total, or what is left, whichever is least, divided among the agents it starts at once;\n\
         and no step outlives the workflow's wall clock.\n\
         \n\
         {PLACE_HELP}"
    )
}

fn runs_help() -> String {
    format!(
        "usage: marion runs open [--budget-usd <n>] [--timeout <secs>] [--label <text>] |\n\
         \x20                  list | get <run id> | cancel <run id> [--force]\n\
         \n\
         A run is one dollar budget and one wall clock shared by every agent started into it\n\
         with `marion run --run <id>`, and by everything those agents start. Each gets no more\n\
         than the run has left. When the budget or the clock is spent, its running agents are\n\
         cancelled, keeping their work, and the run closes. A budget counts input, output,\n\
         cache-read and cache-write tokens, each at its model's rate; a model with no price row\n\
         is counted at the dearest listed rate, and says so; a row in prices.toml in your\n\
         marion config directory prices it (see the guide). On a subscription login the\n\
         figure is an API-equivalent estimate, not a bill.\n\
         \n\
         \x20 open          open a run and print its id; --budget-usd caps the US dollars its\n\
         \x20               agents spend together, --timeout is its wall clock in seconds,\n\
         \x20               --label a name for your own reading\n\
         \x20 list          every run this project has opened, oldest first: its id, state,\n\
         \x20               dollars spent against its budget, how many agents are in it, and its\n\
         \x20               label\n\
         \x20 get <id>      its state (open, cancelling, closed), label, dollars spent against its\n\
         \x20               budget, deadline, and every agent in it\n\
         \x20 cancel <id>   cancel its running agents, keeping their work, and close it; --force\n\
         \x20               kills them now\n\
         \n\
         {PLACE_HELP}"
    )
}

fn ls_help() -> String {
    format!(
        "usage: marion ls [<id> [--follow]] [--attention] [--plain] [--repo <path>]\n\
         \n\
         Show the agent tree. On a terminal it opens the home screen; piped, or\n\
         with --attention, it prints one agent per line. With an <id> it prints that agent's\n\
         detail: its task, the messages it was sent, its tokens, where it worked and how it\n\
         ended. A task id (the handle a background spawn gives its parent) names its agent too.\n\
         \n\
         \x20 --attention          only the agents that need you: blocked, failed, timed out,\n\
         \x20                      ended without reporting, or orphaned\n\
         \x20 --plain              print one agent per line, even on a terminal\n\
         \x20 --follow             with an <id>: print its output as it comes until it ends;\n\
         \x20                      exits 0 when it ended ok\n\
         {PLACE_HELP}\n\
         \n\
         {ID_HELP}\n\
         It never starts a supervisor."
    )
}

fn attach_help() -> String {
    format!(
        "usage: marion attach <id> [--repo <path>]\n\
         \n\
         Open the terminal of an agent started with `marion run --pane`: see its screen and\n\
         type into it. ^] d detaches and leaves it running.\n\
         \n\
         {PLACE_HELP}\n\
         \n\
         {ID_HELP}"
    )
}

fn diff_help() -> String {
    format!(
        "usage: marion diff <id> [--at <commit>] [--tip] [--repo <path>]\n\
         \n\
         Show what an agent's branch added over your HEAD, commit by commit with its patch. The\n\
         patch is shown raw: no diff driver or textconv program the branch names runs, and no\n\
         pager; pipe it to one. It ends naming the commit shown, and `marion merge <id> --at\n\
         <commit>` merges exactly that one. Only a branch marion made for a task is shown.\n\
         \n\
         --at <commit>   show the branch only if it is still at <commit>\n\
         --tip           print only the commit the branch is at\n\
         \n\
         {PLACE_HELP}\n\
         \n\
         {ID_HELP}"
    )
}

fn merge_help() -> String {
    format!(
        "usage: marion merge <id> [--at <commit>] [--repo <path>]\n\
         \x20      marion merge <id> --onto <branch> [--mode ff|branch] [--at <commit>]\n\
         \n\
         Merge an agent's branch into your checkout with `git merge --no-ff`: the one commit it\n\
         is at, never whatever the name points to later. No hook, editor or signing program\n\
         runs, and it refuses when the repository's own config names a filter or merge driver, a\n\
         program a merge would run. Only a branch marion made for a task is merged.\n\
         \n\
         With --onto, the supervisor lands it on <branch> instead, as a workflow's land step\n\
         does, and only for an agent that passed its --verify checks and whose branch is still\n\
         at the commit its contract records. --mode ff (the default) fast-forwards <branch> to\n\
         it and is refused where that would need a merge; --mode branch moves nothing and prints\n\
         the command that merges it. It never makes a merge commit and never forces.\n\
         \n\
         --at <commit>   merge only if the branch is still at <commit>, the one `marion diff`\n\
                         showed; refused, naming both, if the agent moved it since\n\
         \n\
         {PLACE_HELP}\n\
         \n\
         {ID_HELP}"
    )
}

fn shell_help() -> String {
    format!(
        "usage: marion shell <id> [--repo <path>]\n\
         \n\
         Open your $SHELL in the directory an agent worked in: its worktree, or your checkout.\n\
         Exiting the shell comes back.\n\
         \n\
         {PLACE_HELP}\n\
         \n\
         {ID_HELP}"
    )
}

fn steer_help() -> String {
    format!(
        "usage: marion steer <id> [--repo <path>] [--] <message…>\n\
         \x20      marion steer <id> -          read the message from stdin\n\
         \n\
         Send a running agent a message, as you; it reads it at its next turn. Prints which\n\
         agent takes it and exits 0, or exits 1 with the reason it was refused. Options go\n\
         before the message; `--` ends them, so the message may start with a dash.\n\
         \n\
         {PLACE_HELP}\n\
         \n\
         {ID_HELP}\n\
         It never starts a supervisor."
    )
}

fn cancel_help() -> String {
    format!(
        "usage: marion cancel <id> [--force] [--repo <path>]\n\
         \n\
         Stop a running agent and everything below it. Each running turn is stopped the way its\n\
         harness allows, deepest first, and whatever is still running when its grace ends is\n\
         killed. Work each agent committed is kept, and every one is recorded as cancelled.\n\
         --force kills the agent at once instead. It does not ask first: typing the command is\n\
         the confirmation.\n\
         \n\
         {PLACE_HELP}\n\
         \n\
         {ID_HELP}\n\
         It never starts a supervisor."
    )
}

fn resume_help() -> String {
    format!(
        "usage: marion resume <id> [--prompt <text>] [options]\n\
         \n\
         Bring back an ended agent from its recorded session (one that finished, or whose\n\
         supervisor stopped), and watch it as `marion run` does. --prompt gives it something\n\
         new to start from.\n\
         \n\
         \x20 --prompt <text>      a message to resume with\n\
         {PLACE_HELP}\n\
         \n\
         {ID_HELP}\n\
         It is looked up in this project's journal, so it works with no supervisor running."
    )
}

fn mcp_help() -> String {
    let tools = super::mcp_tool_names();
    format!(
        "usage: marion mcp [--repo <path>]\n\
         \n\
         Serve marion's tools over stdio to an MCP client you configure, for example:\n\
         \x20 command: \"marion\", args: [\"mcp\", \"--repo\", \"/path/to/repo\"]\n\
         The tools: {tools}.\n\
         Its spawn starts an agent the way `marion run` does. stdout carries only JSON-RPC.\n\
         \n\
         {PLACE_HELP}",
        tools = tools.join(", "),
    )
}

fn login_help() -> String {
    format!(
        "{}\n\
         \n\
         An agent whose type or --model names a provider (`--model openrouter:<model>`) runs on\n\
         the key stored for it. `list` shows each provider and which keys are stored, never a\n\
         key. These are API keys; a harness's own login is a `marion profile`, and marion never\n\
         reuses a vendor's subscription login.",
        marion_supervisor::login::USAGE
    )
}

fn profile_help() -> String {
    format!(
        "{}\n\
         \n\
         A profile is another login for a harness, kept in its own directory. `add` creates it\n\
         and prints the one command that logs in (marion never runs it); `list` shows each\n\
         profile's login state and last usage; `use` makes one the harness's default; `rm`\n\
         forgets one, and --purge also deletes its directory. `marion run --profile <name>`\n\
         picks one for a single run.",
        marion_supervisor::profile_cli::USAGE
    )
}

fn export_help() -> String {
    "usage: marion export <id> [--md | --html] [-o <file>] [--include-prompt] [--full-diff]\n\
     \x20                     [--timeline all|<n>] [--repo <path>]\n\
     \n\
     Write a shareable report of a node and everything under it: each node's task, steers,\n\
     activity, checks, result, landed branch and tokens, as Markdown (the default) or one\n\
     self-contained HTML file (--html, or -o report.html). Keys, secret-shaped strings and\n\
     your home directory are scrubbed; the root's own prompt is left out unless\n\
     --include-prompt. -o writes the file owner-only. It reads the project's files and starts\n\
     no supervisor."
        .to_string()
}

fn trust_help() -> String {
    format!(
        "{}\n\
         \n\
         A repository's .marion/agents.toml can name a command for an agent type to run. marion\n\
         runs it only after you have read the file and allowed it: `allow` records the file's\n\
         content hash, and any later edit needs allowing again; `deny` forgets it; `list` shows\n\
         what you have allowed.",
        marion_supervisor::trust::USAGE
    )
}

fn notify_help() -> String {
    format!(
        "usage: marion notify on | off | status | test [--repo <path>] [--state-dir <path>]\n\
         \n\
         Tell you when an agent ends or needs you, by a desktop notice or, where there is no\n\
         notifier, a ring in the terminal marion is showing. Off unless you turn it on. `on`\n\
         and `off` apply at once to this project's running supervisor, and to every other\n\
         when it next starts. `status` shows what is on and how it is shown; `test` sends one\n\
         notice now.\n\
         \n\
         {PLACE_HELP}"
    )
}

fn doctor_help() -> String {
    format!(
        "{}\n\
         \n\
         Check each harness: whether it is installed, its version, and what marion can do with\n\
         it, plus the API keys `marion key add` stored. It makes no model call unless --try is\n\
         given, which runs one tiny real task per harness (and costs a little). --harness checks\n\
         one; --acp-command adds an ACP agent by its command line; --providers checks only the\n\
         stored keys.",
        marion_supervisor::doctor::USAGE
    )
}
