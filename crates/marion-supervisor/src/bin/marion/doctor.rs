//! **`marion doctor`**: hands the probes to the `marion-supervisor` installed beside this binary.

use std::process::ExitCode;

use super::cli::{self, Exit};
use super::supervisor_binary;

/// `marion doctor …` is `marion-supervisor doctor …`: the supervisor owns the probes, and this
/// replaces the process with it so its output, exit code and signals are the doctor's own.
pub(super) fn doctor_main(argv: &[String]) -> Result<ExitCode, Exit> {
    use std::os::unix::process::CommandExt;
    if cli::asks_for_help(&argv[1..]) {
        return Err(Exit::Help);
    }
    let supervisor = supervisor_binary();
    let mut doctor = std::process::Command::new(&supervisor);
    doctor.arg("doctor").args(&argv[1..]);
    // So the doctor reports this marion, not whichever one it would find on its own.
    if let Ok(me) = std::env::current_exe() {
        doctor.env(marion_supervisor::preflight::CLIENT_EXE_ENV, me);
    }
    let e = doctor.exec();
    eprintln!(
        "marion: cannot run {} doctor: {e}. marion-supervisor is installed with marion and must \
         sit in the same directory",
        supervisor.display()
    );
    Ok(ExitCode::FAILURE)
}
