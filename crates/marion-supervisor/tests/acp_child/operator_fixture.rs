use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus as ProcessExitStatus};
use std::time::Instant;

use marion_core::contract::AgentId;
use marion_supervisor::pty::{PtyHost, PtyMaster, StdinPlan, spawn_pty};
use serde_json::Value;

use super::TREE_SIZE;

/// A shipped `marion tree`, with its stdin/stdout attached to a real operator PTY and its output
/// durably recorded as asciicast. `PtyHost` owns and reaps the process even if an assertion fails.
pub(super) struct TreeOperator {
    host: PtyHost,
    cast: PathBuf,
}

impl TreeOperator {
    pub(super) fn open(dir: &Path, repo: &Path, state: &Path) -> Self {
        let cast = dir.join("tree-operator.cast");
        let master = PtyMaster::open(TREE_SIZE).expect("the tree operator's PTY opens");
        let host = PtyHost::start(
            AgentId("tree-operator".into()),
            master,
            &cast,
            TREE_SIZE,
            "xterm-256color",
            Instant::now(),
        )
        .expect("the tree operator's asciicast starts");

        let mut command = Command::new(env!("CARGO_BIN_EXE_marion"));
        command
            .args([
                "tree",
                "--repo",
                &repo.to_string_lossy(),
                "--state-dir",
                &state.to_string_lossy(),
            ])
            .current_dir(dir)
            .env("TERM", "xterm-256color");
        let witness = marion_harness::ExecutionSurfaces::opaque()
            .display_plane()
            .expect("a full-screen operator client has a display plane");
        let child = spawn_pty(
            witness,
            &mut command,
            host.master(),
            StdinPlan::TerminalSlave,
            None,
        )
        .expect("the shipped tree starts on the operator PTY");
        host.adopt(child);
        Self { host, cast }
    }

    pub(super) fn type_in(&self, bytes: &[u8]) {
        self.host
            .master()
            .write_all(bytes)
            .expect("the operator types into the tree PTY");
    }

    pub(super) fn records(&self) -> Vec<(String, String)> {
        tree_cast_records(&self.cast)
    }

    pub(super) fn term(&self) -> marion_term::Term {
        let mut term = marion_term::Term::with_options(
            marion_term::Size::new(TREE_SIZE.cols as usize, TREE_SIZE.rows as usize),
            marion_tui::grid_options(),
        );
        for (code, data) in tree_cast_records(&self.cast) {
            match code.as_str() {
                "o" => term.advance(data.as_bytes()),
                "r" => {
                    if let Some((cols, rows)) = data.split_once('x')
                        && let (Ok(cols), Ok(rows)) = (cols.parse(), rows.parse())
                    {
                        term.resize(marion_term::Size::new(cols, rows));
                    }
                }
                _ => {}
            }
        }
        term
    }

    pub(super) fn exit_status(&self) -> Option<ProcessExitStatus> {
        if !self
            .host
            .poll_exited_unreaped()
            .expect("the tree client can be polled")
        {
            return None;
        }
        self.host
            .shutdown()
            .expect("the exited tree client is reaped")
    }
}

fn tree_cast_records(path: &Path) -> Vec<(String, String)> {
    let Ok(cast) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    cast.lines()
        .skip(1)
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|record| {
            let fields = record.as_array()?;
            Some((
                fields.get(1)?.as_str()?.to_string(),
                fields.get(2)?.as_str()?.to_string(),
            ))
        })
        .collect()
}

pub(super) fn buffer_row(buffer: &ratatui::buffer::Buffer, y: u16) -> String {
    let mut row = (0..buffer.area.width)
        .map(|x| buffer[(x, y)].symbol().chars().next().unwrap_or(' '))
        .collect::<String>();
    row.truncate(row.trim_end().len());
    row
}

pub(super) fn buffer_columns(
    buffer: &ratatui::buffer::Buffer,
    y: u16,
    from: u16,
    to: u16,
) -> String {
    let mut text = (from..to)
        .map(|x| buffer[(x, y)].symbol().chars().next().unwrap_or(' '))
        .collect::<String>();
    text.truncate(text.trim_end().len());
    text
}

pub(super) fn selected_style(
    buffer: &ratatui::buffer::Buffer,
    row: u16,
    modifier: ratatui::style::Modifier,
) -> bool {
    (0..marion_tui::tree::TREE_COLUMN)
        .all(|x| buffer[(x, row)].style().add_modifier.contains(modifier))
}
