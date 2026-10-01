//! **`marion key`, `login`, `logout` and `profile`**: the operator's own keys and logins, each
//! parsed by its library module.

use std::process::ExitCode;

use super::cli::{self, Exit};

/// `marion login` and `marion logout`, parsed by their own module.
pub(super) fn login_main(argv: &[String]) -> Result<ExitCode, Exit> {
    if cli::asks_for_help(&argv[1..]) {
        return Err(Exit::Help);
    }
    Ok(marion_supervisor::login::main(argv))
}

/// `marion profile`, parsed by its own module.
pub(super) fn profile_main(argv: &[String]) -> Result<ExitCode, Exit> {
    if cli::asks_for_help(&argv[1..]) {
        return Err(Exit::Help);
    }
    Ok(marion_supervisor::profile_cli::main(&argv[1..]))
}
