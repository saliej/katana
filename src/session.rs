//! The open repository tabs, saved whenever they change and restored on the
//! next start. Session state is not a preference, so it lives in the state
//! directory rather than next to `settings.json`:
//!
//! - Linux and other Unix: `$XDG_STATE_HOME/katana/session.json`
//!   (default `~/.local/state/katana/session.json`)
//! - Windows: `%LOCALAPPDATA%\Katana\session.json`
//! - macOS: `~/Library/Application Support/Katana/session.json`
//!
//! `KATANA_CONFIG_DIR`, when set, holds this file too (the tests use it).

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

pub const FILE_NAME: &str = "session.json";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Session {
    /// Repository roots in tab order.
    pub repos: Vec<PathBuf>,
    /// Index of the active tab in `repos`.
    pub active: usize,
}

impl Session {
    pub fn load() -> Self {
        let Some(path) = session_path() else {
            return Self::default();
        };
        crate::settings::prune_write_temps(&path);
        match std::fs::read_to_string(&path) {
            Ok(text) => Self::from_json(&text).unwrap_or_else(|err| {
                eprintln!("katana: ignoring {}: {err}", path.display());
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) {
        let Some(path) = session_path() else {
            return;
        };
        if let Err(err) = crate::settings::write_atomic(&path, self.to_json().as_bytes()) {
            eprintln!("katana: could not save {}: {err}", path.display());
        }
    }

    fn from_json(text: &str) -> Result<Self, String> {
        let value: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let repos: Vec<PathBuf> = value
            .get("open_repos")
            .and_then(Value::as_array)
            .ok_or("missing open_repos")?
            .iter()
            .filter_map(Value::as_str)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .collect();
        let active = value
            .get("active")
            .and_then(Value::as_u64)
            .map(|i| i as usize)
            .filter(|&i| i < repos.len())
            .unwrap_or(0);
        Ok(Self { repos, active })
    }

    fn to_json(&self) -> String {
        // Paths that are not valid Unicode cannot be stored in JSON strings;
        // such a tab is simply not restored.
        let repos: Vec<&str> = self.repos.iter().filter_map(|p| p.to_str()).collect();
        let active = self
            .repos
            .get(self.active)
            .and_then(|p| p.to_str())
            .and_then(|p| repos.iter().position(|r| *r == p))
            .unwrap_or(0);
        let mut text = serde_json::to_string_pretty(&json!({
            "open_repos": repos,
            "active": active,
        }))
        .unwrap_or_default();
        text.push('\n');
        text
    }
}

fn session_path() -> Option<PathBuf> {
    if std::env::var_os("KATANA_CONFIG_DIR").is_some_and(|d| !d.is_empty()) {
        return crate::settings::config_dir().map(|d| d.join(FILE_NAME));
    }
    state_dir().map(|d| d.join(FILE_NAME))
}

fn state_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        return std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Katana"));
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if cfg!(target_os = "macos") {
        return home.map(|h| h.join("Library/Application Support/Katana"));
    }
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home.map(|h| h.join(".local/state")))
        .map(|d| d.join("katana"))
}

/// Merge the startup tabs: the restored session first, then the repositories
/// given on the command line (or the current directory's), skipping
/// duplicates. Returns the tab order and the index to activate: the last
/// explicitly requested repository, else the session's active tab.
pub fn merge_startup(
    restored: &[PathBuf],
    restored_active: Option<&Path>,
    requested: &[PathBuf],
) -> (Vec<PathBuf>, usize) {
    let mut tabs: Vec<PathBuf> = Vec::new();
    for path in restored.iter().chain(requested) {
        if !tabs.contains(path) {
            tabs.push(path.clone());
        }
    }
    let active_path = requested.last().map(PathBuf::as_path).or(restored_active);
    let active = active_path
        .and_then(|p| tabs.iter().position(|t| t == p))
        .unwrap_or(0);
    (tabs, active)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_validates() {
        let root = std::env::current_dir().unwrap();
        let session = Session {
            repos: vec![root.join("a"), root.join("b")],
            active: 1,
        };
        assert_eq!(Session::from_json(&session.to_json()).unwrap(), session);
        let bad = json!({"open_repos": session.repos, "active": 5});
        assert_eq!(Session::from_json(&bad.to_string()).unwrap().active, 0);
        let mixed = json!({"open_repos": ["rel", root]});
        assert_eq!(
            Session::from_json(&mixed.to_string()).unwrap().repos,
            vec![root]
        );
        assert!(Session::from_json("{}").is_err());
        assert!(Session::from_json("nope").is_err());
    }

    #[test]
    fn startup_merges_session_and_requested_repos() {
        let a = PathBuf::from("/src/a");
        let b = PathBuf::from("/src/b");
        let c = PathBuf::from("/src/c");
        // Restore only: keep the saved active tab.
        assert_eq!(
            merge_startup(&[a.clone(), b.clone()], Some(&b), &[]),
            (vec![a.clone(), b.clone()], 1)
        );
        // A requested repo is appended and becomes active.
        assert_eq!(
            merge_startup(&[a.clone(), b.clone()], Some(&b), std::slice::from_ref(&c)),
            (vec![a.clone(), b.clone(), c.clone()], 2)
        );
        // An already-open repo is not duplicated, just activated.
        assert_eq!(
            merge_startup(&[a.clone(), b.clone()], Some(&b), std::slice::from_ref(&a)),
            (vec![a.clone(), b.clone()], 0)
        );
        assert_eq!(merge_startup(&[], None, &[]), (vec![], 0));
    }
}
