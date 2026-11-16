//! **The operator's own marion settings**: `$XDG_CONFIG_HOME/marion/config.toml` (else
//! `~/.config/marion/config.toml`).
//!
//! User-level only. A repository's `.marion/` is never read for anything here, and neither is an
//! MCP call or an agent type: what this file decides is the operator's alone to decide.
//!
//! ```toml
//! [delegation]
//! # Let a node start a child with more authority than its own (a sandboxed codex starting
//! # claude, a read-only planner starting an implementer). Each such spawn is journaled and
//! # shown on the node.
//! allow_wider_children = true
//!
//! [limits]
//! # Raise the ceilings every node starts under (see `node_limits`).
//! max_open_files = 16384
//! max_processes = 8192
//! ```
//!
//! Beside it, `prices.toml` holds the operator's own price rows ([`prices_in`]).

use std::path::{Path, PathBuf};

use marion_core::price::PriceTable;
use serde::Deserialize;

/// The file's name under marion's config directory.
pub const CONFIG_FILE: &str = "config.toml";

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    delegation: Delegation,
    #[serde(default)]
    limits: Limits,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Limits {
    max_open_files: Option<u64>,
    max_processes: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Delegation {
    #[serde(default)]
    allow_wider_children: bool,
}

/// Where the file is, or would be.
pub fn path() -> Option<PathBuf> {
    crate::credentials::config_dir()
        .ok()
        .map(|d| d.join(CONFIG_FILE))
}

/// **Whether the operator allows a node to start a child with more authority than its own**, from
/// [`path`]. No file, or no key, is `false`. A file that exists and cannot be read or parsed is an
/// error naming it: an opt-in the operator believes they set must not silently read as off, and a
/// typo must not silently read as on.
pub fn allow_wider_children() -> Result<bool, String> {
    read().map(|f| f.delegation.allow_wider_children)
}

/// **The ceilings every node starts under**, from [`path`]: the operator's where stated, else
/// [`crate::node_limits`]'s defaults.
pub fn node_limits() -> Result<crate::node_limits::NodeLimits, String> {
    read().map(|f| limits_of(&f))
}

fn limits_of(f: &File) -> crate::node_limits::NodeLimits {
    let defaults = crate::node_limits::NodeLimits::default();
    crate::node_limits::NodeLimits {
        open_files: f.limits.max_open_files.unwrap_or(defaults.open_files),
        processes: f.limits.max_processes.unwrap_or(defaults.processes),
    }
}

/// The file, parsed. No file is every default; one that cannot be read or parsed is an error
/// naming it.
fn read() -> Result<File, String> {
    let Some(path) = path() else {
        return Ok(File::default());
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(File::default()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    toml::from_str::<File>(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// The operator's price rows' file name under marion's config directory.
pub const PRICES_FILE: &str = "prices.toml";

/// **The price table with the operator's own rows** from [`PRICES_FILE`] in `dir`, their config
/// directory ([`crate::credentials::config_dir`]): `None` where there is no such file, so the
/// built-in table stands, and an error naming the file and line where it is malformed. **Only**
/// that directory: a repository's `.marion/` is never consulted, since a project that priced its
/// own work could make it look free and defeat a budget.
pub fn prices_in(dir: &Path) -> Result<Option<PriceTable>, String> {
    let path = dir.join(PRICES_FILE);
    match std::fs::read_to_string(&path) {
        Ok(text) => PriceTable::builtin()
            .with_operator(&text)
            .map(Some)
            .map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// **Price this process's tokens with the operator's rows too** ([`prices_in`] their config
/// directory), once, at startup: never per usage sample, and the file is not watched. A file
/// that cannot be used is the error returned, and the built-in table stands — whose fallback
/// over-counts the models only that file priced, never under-counts them.
pub fn install_prices() -> Result<(), String> {
    let Ok(dir) = crate::credentials::config_dir() else {
        return Ok(());
    };
    if let Some(table) = prices_in(&dir)? {
        marion_core::price::install(table);
    }
    Ok(())
}

#[cfg(test)]
fn parse(text: &str) -> Result<bool, toml::de::Error> {
    toml::from_str::<File>(text).map(|f| f.delegation.allow_wider_children)
}

#[cfg(test)]
mod tests {
    use super::*;

    use marion_core::price::Basis;

    const ROW: &str = "[[model]]\npatterns = [\"acme/house-*\"]\ninput = 0.5\noutput = 1.0\n\
                       cache_read = 0.05\ncache_write = 0.5\n";

    /// A scratch directory under /tmp, emptied: never the operator's real config directory.
    fn scratch(name: &str) -> PathBuf {
        let d = PathBuf::from(format!("/tmp/mpo-uc-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn the_operators_price_rows_are_read_from_their_config_directory() {
        let config = scratch("prices");
        assert!(prices_in(&config).unwrap().is_none(), "no file, no table");
        std::fs::write(config.join(PRICES_FILE), ROW).unwrap();
        let table = prices_in(&config).unwrap().unwrap();
        assert_eq!(table.rate(Some("acme/house-7b")).1, Basis::Listed);
        let _ = std::fs::remove_dir_all(config);
    }

    /// **A malformed file is an error naming it and its line**, never a silent built-in table.
    #[test]
    fn a_malformed_prices_file_is_an_error_naming_the_file_and_line() {
        let config = scratch("bad-prices");
        let path = config.join(PRICES_FILE);
        std::fs::write(&path, ROW.replace("output = 1.0", "output = -1.0")).unwrap();
        let e = prices_in(&config).unwrap_err();
        assert!(e.starts_with(&path.display().to_string()), "{e}");
        assert!(e.contains("line 4"), "{e}");
        std::fs::write(&path, ROW.replace("cache_write = 0.5\n", "")).unwrap();
        assert!(prices_in(&config).unwrap_err().contains("cache_write"));
        let _ = std::fs::remove_dir_all(config);
    }

    /// **A repository cannot price its own work**: a `prices.toml` in its `.marion/` (or at its
    /// root) is never read, so the model it names stays an estimate at the fallback rate.
    #[test]
    fn a_repositorys_prices_file_is_ignored() {
        let repo = scratch("repo");
        std::fs::create_dir_all(repo.join(".marion")).unwrap();
        let free = ROW
            .replace("0.5", "0.0")
            .replace("1.0", "0.0")
            .replace("0.05", "0.0");
        std::fs::write(repo.join(".marion").join(PRICES_FILE), &free).unwrap();
        std::fs::write(repo.join(PRICES_FILE), &free).unwrap();
        let config = scratch("repo-config");
        assert!(prices_in(&config).unwrap().is_none());
        std::fs::write(config.join(PRICES_FILE), "").unwrap();
        let table = prices_in(&config).unwrap().unwrap();
        assert_eq!(table.rate(Some("acme/house-7b")).1, Basis::Fallback);
        let _ = std::fs::remove_dir_all(repo);
        let _ = std::fs::remove_dir_all(config);
    }

    #[test]
    fn the_opt_in_is_off_unless_the_operator_states_it() {
        assert!(!parse("").unwrap());
        assert!(!parse("[delegation]\n").unwrap());
        assert!(parse("[delegation]\nallow_wider_children = true\n").unwrap());
        assert!(
            parse("[delegation]\nallow_wider_childen = true\n").is_err(),
            "a misspelt key is an error, never a silent default"
        );
    }

    #[test]
    fn the_operator_raises_a_node_ceiling_and_the_other_keeps_its_default() {
        let f: File = toml::from_str("[limits]\nmax_open_files = 16384\n").unwrap();
        let limits = limits_of(&f);
        assert_eq!(limits.open_files, 16384);
        assert_eq!(limits.processes, crate::node_limits::DEFAULT_PROCESSES);
        assert!(toml::from_str::<File>("[limits]\nmax_files = 1\n").is_err());
    }
}
