//! User preferences, persisted as JSON in the platform config directory:
//!
//! - Linux and other Unix: `$XDG_CONFIG_HOME/katana/settings.json`
//!   (default `~/.config/katana/settings.json`)
//! - Windows: `%APPDATA%\Katana\settings.json`
//! - macOS: `~/Library/Application Support/Katana/settings.json`
//!
//! `KATANA_CONFIG_DIR` overrides the directory (the tests use it). Unknown
//! keys are kept when saving, so newer files survive older builds.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

pub const FILE_NAME: &str = "settings.json";

/// Where the commit details panel sits in the History view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetailPosition {
    Right,
    Bottom,
}

impl DetailPosition {
    pub fn as_str(self) -> &'static str {
        match self {
            DetailPosition::Right => "right",
            DetailPosition::Bottom => "bottom",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "right" => Some(DetailPosition::Right),
            "bottom" => Some(DetailPosition::Bottom),
            _ => None,
        }
    }
}

/// A resizable split between two panes. Sizes are stored under `splits` in
/// the settings file, keyed by [`SplitId::key`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitId {
    /// Details panel, Changes tab: file list | diff.
    CommitChanges,
    /// Details panel, Files tab: file tree | file contents.
    CommitFiles,
    /// Changes section: changed files | diff.
    WorkingFiles,
    /// Changes section: files and diff | commit message composer.
    Composer,
    /// Repository sidebar | main area.
    Sidebar,
    /// Stashes view: changed files | diff.
    StashFiles,
}

/// How a split's size is measured.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SplitUnit {
    /// Fraction of the container taken by the sized pane.
    Ratio,
    /// Fixed size in pixels of the sized pane.
    Pixels,
}

/// Which pane the stored size applies to (the other one fills the rest).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizedPane {
    First,
    Second,
}

impl SplitId {
    const ALL: [SplitId; 6] = [
        SplitId::CommitChanges,
        SplitId::CommitFiles,
        SplitId::WorkingFiles,
        SplitId::Composer,
        SplitId::Sidebar,
        SplitId::StashFiles,
    ];

    pub fn key(self) -> &'static str {
        match self {
            SplitId::CommitChanges => "commit_changes",
            SplitId::CommitFiles => "commit_files",
            SplitId::WorkingFiles => "working_files",
            SplitId::Composer => "composer",
            SplitId::Sidebar => "sidebar",
            SplitId::StashFiles => "stash_files",
        }
    }

    pub fn default_size(self) -> f32 {
        match self {
            SplitId::CommitChanges => 0.34,
            SplitId::CommitFiles => 0.36,
            SplitId::WorkingFiles => 0.32,
            SplitId::Composer => 236.,
            SplitId::Sidebar => 240.,
            SplitId::StashFiles => 0.3,
        }
    }

    pub fn unit(self) -> SplitUnit {
        match self {
            SplitId::Composer | SplitId::Sidebar => SplitUnit::Pixels,
            _ => SplitUnit::Ratio,
        }
    }

    fn limits(self) -> (f32, f32) {
        match self {
            SplitId::Composer => (168., 560.),
            SplitId::Sidebar => (150., 480.),
            _ => (0.12, 0.88),
        }
    }

    pub fn sized_pane(self) -> SizedPane {
        match self {
            SplitId::Composer => SizedPane::Second,
            _ => SizedPane::First,
        }
    }

    pub fn clamp(self, size: f32) -> f32 {
        let (min, max) = self.limits();
        if size.is_finite() {
            size.clamp(min, max)
        } else {
            self.default_size()
        }
    }
}

/// How diffs are laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffView {
    Unified,
    SideBySide,
}

impl DiffView {
    pub fn as_str(self) -> &'static str {
        match self {
            DiffView::Unified => "unified",
            DiffView::SideBySide => "side-by-side",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "unified" => Some(DiffView::Unified),
            "side-by-side" | "split" => Some(DiffView::SideBySide),
            _ => None,
        }
    }
}

/// The tabs of the commit details panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetailTab {
    Details,
    Changes,
    Files,
}

impl DetailTab {
    pub const ALL: [DetailTab; 3] = [DetailTab::Details, DetailTab::Changes, DetailTab::Files];

    pub fn as_str(self) -> &'static str {
        match self {
            DetailTab::Details => "details",
            DetailTab::Changes => "changes",
            DetailTab::Files => "files",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            DetailTab::Details => "Details",
            DetailTab::Changes => "Changes",
            DetailTab::Files => "Files",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        DetailTab::ALL.into_iter().find(|t| t.as_str() == value)
    }
}

pub const DEFAULT_DETAIL_WIDTH: f32 = 560.;
pub const DEFAULT_DETAIL_HEIGHT: f32 = 340.;
/// The panel never shrinks below these, so its actions stay usable.
pub const MIN_DETAIL_WIDTH: f32 = 300.;
pub const MIN_DETAIL_HEIGHT: f32 = 160.;
/// Room always left for the commit list next to (or above) the panel.
pub const MIN_LIST_SIZE: f32 = 220.;

#[derive(Clone, Debug)]
pub struct Settings {
    pub detail_position: DetailPosition,
    /// Panel width when docked right, in logical pixels.
    pub detail_width: f32,
    /// Panel height when docked at the bottom, in logical pixels.
    pub detail_height: f32,
    /// Reopen the repositories that were open when Katana last closed.
    pub restore_session: bool,
    /// The details panel tab shown for a selected commit.
    pub detail_tab: DetailTab,
    /// Unified or side-by-side diffs.
    pub diff_view: DiffView,
    /// Show commit message bodies as rendered Markdown (else plain text).
    pub render_markdown: bool,
    /// Fetch author avatars from Gravatar (and GitHub for its no-reply
    /// addresses); when off, authors are shown as colored initials.
    pub load_avatars: bool,
    /// Repositories (paths) fetched in the background every few minutes.
    auto_fetch: BTreeSet<String>,
    /// Sizes of the resizable panes that differ from their defaults.
    splits: BTreeMap<String, f32>,
    /// Changed since the last save (set while dragging a splitter).
    pub dirty: bool,
    path: Option<PathBuf>,
    extra: Map<String, Value>,
}

impl gpui::Global for Settings {}

impl Default for Settings {
    fn default() -> Self {
        Self {
            detail_position: DetailPosition::Right,
            detail_width: DEFAULT_DETAIL_WIDTH,
            detail_height: DEFAULT_DETAIL_HEIGHT,
            restore_session: true,
            detail_tab: DetailTab::Details,
            diff_view: DiffView::Unified,
            render_markdown: true,
            load_avatars: true,
            auto_fetch: BTreeSet::new(),
            splits: BTreeMap::new(),
            dirty: false,
            path: None,
            extra: Map::new(),
        }
    }
}

impl Settings {
    /// Load from the config directory; a missing or unreadable file gives
    /// the defaults (a broken file is reported but not overwritten until the
    /// next change).
    pub fn load() -> Self {
        let Some(path) = config_dir().map(|dir| dir.join(FILE_NAME)) else {
            return Self::default();
        };
        prune_write_temps(&path);
        let mut settings = match std::fs::read_to_string(&path) {
            Ok(text) => Self::from_json(&text).unwrap_or_else(|err| {
                eprintln!("katana: ignoring {}: {err}", path.display());
                Self::default()
            }),
            Err(_) => Self::default(),
        };
        settings.path = Some(path);
        settings
    }

    fn from_json(text: &str) -> Result<Self, String> {
        let Value::Object(mut map) = serde_json::from_str(text).map_err(|e| e.to_string())? else {
            return Err("expected a JSON object".to_string());
        };
        let mut settings = Self::default();
        if let Some(position) = map
            .remove("detail_position")
            .and_then(|v| v.as_str().and_then(DetailPosition::parse))
        {
            settings.detail_position = position;
        }
        if let Some(width) = map.remove("detail_width").and_then(|v| v.as_f64()) {
            settings.detail_width = clamp_size(width as f32, MIN_DETAIL_WIDTH);
        }
        if let Some(height) = map.remove("detail_height").and_then(|v| v.as_f64()) {
            settings.detail_height = clamp_size(height as f32, MIN_DETAIL_HEIGHT);
        }
        if let Some(restore) = map.remove("restore_session").and_then(|v| v.as_bool()) {
            settings.restore_session = restore;
        }
        if let Some(tab) = map
            .remove("detail_tab")
            .and_then(|v| v.as_str().and_then(DetailTab::parse))
        {
            settings.detail_tab = tab;
        }
        if let Some(view) = map
            .remove("diff_view")
            .and_then(|v| v.as_str().and_then(DiffView::parse))
        {
            settings.diff_view = view;
        }
        if let Some(render) = map.remove("render_markdown").and_then(|v| v.as_bool()) {
            settings.render_markdown = render;
        }
        if let Some(load) = map.remove("load_avatars").and_then(|v| v.as_bool()) {
            settings.load_avatars = load;
        }
        if let Some(Value::Array(repos)) = map.remove("auto_fetch") {
            settings.auto_fetch = repos
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect();
        }
        if let Some(Value::Object(splits)) = map.remove("splits") {
            for id in SplitId::ALL {
                if let Some(size) = splits.get(id.key()).and_then(Value::as_f64) {
                    settings
                        .splits
                        .insert(id.key().to_string(), id.clamp(size as f32));
                }
            }
        }
        settings.extra = map;
        Ok(settings)
    }

    fn to_json(&self) -> String {
        let mut map = self.extra.clone();
        map.insert(
            "detail_position".to_string(),
            json!(self.detail_position.as_str()),
        );
        map.insert("detail_width".to_string(), json!(self.detail_width.round()));
        map.insert(
            "detail_height".to_string(),
            json!(self.detail_height.round()),
        );
        map.insert("restore_session".to_string(), json!(self.restore_session));
        map.insert("detail_tab".to_string(), json!(self.detail_tab.as_str()));
        map.insert("diff_view".to_string(), json!(self.diff_view.as_str()));
        map.insert("render_markdown".to_string(), json!(self.render_markdown));
        map.insert("load_avatars".to_string(), json!(self.load_avatars));
        if !self.auto_fetch.is_empty() {
            map.insert("auto_fetch".to_string(), json!(self.auto_fetch));
        }
        if !self.splits.is_empty() {
            let splits: Map<String, Value> = self
                .splits
                .iter()
                .map(|(k, v)| (k.clone(), json!((f64::from(*v) * 1000.).round() / 1000.)))
                .collect();
            map.insert("splits".to_string(), Value::Object(splits));
        }
        let mut text = serde_json::to_string_pretty(&Value::Object(map)).unwrap_or_default();
        text.push('\n');
        text
    }

    /// Write the settings file (atomically). Errors are reported, not fatal.
    pub fn save(&mut self) {
        self.dirty = false;
        let Some(path) = self.path.clone() else {
            return;
        };
        if let Err(err) = write_atomic(&path, self.to_json().as_bytes()) {
            eprintln!("katana: could not save {}: {err}", path.display());
        }
    }

    pub fn save_if_dirty(&mut self) {
        if self.dirty {
            self.save();
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// The panel size along its docking axis.
    pub fn detail_size(&self) -> f32 {
        match self.detail_position {
            DetailPosition::Right => self.detail_width,
            DetailPosition::Bottom => self.detail_height,
        }
    }

    /// Resize the panel for the current position, keeping at least
    /// `MIN_LIST_SIZE` of the `available` space for the commit list.
    /// Marks the settings dirty; the caller saves when the drag ends.
    pub fn set_detail_size(&mut self, size: f32, available: f32) {
        let min = match self.detail_position {
            DetailPosition::Right => MIN_DETAIL_WIDTH,
            DetailPosition::Bottom => MIN_DETAIL_HEIGHT,
        };
        let max = (available - MIN_LIST_SIZE).max(min);
        let size = size.clamp(min, max);
        match self.detail_position {
            DetailPosition::Right => self.detail_width = size,
            DetailPosition::Bottom => self.detail_height = size,
        }
        self.dirty = true;
    }

    pub fn reset_detail_size(&mut self) {
        match self.detail_position {
            DetailPosition::Right => self.detail_width = DEFAULT_DETAIL_WIDTH,
            DetailPosition::Bottom => self.detail_height = DEFAULT_DETAIL_HEIGHT,
        }
        self.save();
    }

    /// Current size of a split (ratio or pixels, see [`SplitId::unit`]).
    pub fn split(&self, id: SplitId) -> f32 {
        self.splits
            .get(id.key())
            .copied()
            .unwrap_or_else(|| id.default_size())
    }

    /// Resize during a drag; saved when the drag ends.
    pub fn set_split(&mut self, id: SplitId, size: f32) {
        self.splits.insert(id.key().to_string(), id.clamp(size));
        self.dirty = true;
    }

    pub fn reset_split(&mut self, id: SplitId) {
        self.splits.remove(id.key());
        self.save();
    }

    /// Whether the repository at `path` is fetched in the background.
    pub fn auto_fetch(&self, path: &Path) -> bool {
        self.auto_fetch.contains(&path.display().to_string())
    }

    pub fn set_auto_fetch(&mut self, path: &Path, enabled: bool) {
        let key = path.display().to_string();
        let changed = if enabled {
            self.auto_fetch.insert(key)
        } else {
            self.auto_fetch.remove(&key)
        };
        if changed {
            self.save();
        }
    }

    pub fn set_render_markdown(&mut self, render: bool) {
        if self.render_markdown != render {
            self.render_markdown = render;
            self.save();
        }
    }

    pub fn set_diff_view(&mut self, view: DiffView) {
        if self.diff_view != view {
            self.diff_view = view;
            self.save();
        }
    }

    pub fn set_detail_tab(&mut self, tab: DetailTab) {
        if self.detail_tab != tab {
            self.detail_tab = tab;
            self.save();
        }
    }

    pub fn set_detail_position(&mut self, position: DetailPosition) {
        if self.detail_position != position {
            self.detail_position = position;
            self.save();
        }
    }
}

fn clamp_size(size: f32, min: f32) -> f32 {
    if size.is_finite() {
        size.clamp(min, 10_000.)
    } else {
        min
    }
}

pub(crate) fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("KATANA_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    if cfg!(windows) {
        return std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("Katana"));
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if cfg!(target_os = "macos") {
        return home.map(|h| h.join("Library/Application Support/Katana"));
    }
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home.map(|h| h.join(".config")))
        .map(|d| d.join("katana"))
}

/// Recognize only the temporary names generated by write_atomic.
pub(crate) fn atomic_target(name: &str) -> Option<&str> {
    let (target, nonce) = name.strip_suffix(".tmp")?.rsplit_once('.')?;
    (nonce.len() == 16 && nonce.bytes().all(|b| b.is_ascii_hexdigit())).then_some(target)
}

// Give concurrent writers a full day before treating a temporary as abandoned.
pub(crate) const TEMP_TTL: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

pub(crate) fn prune_write_temps(path: &Path) {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    let Some(entries) = path.parent().and_then(|d| std::fs::read_dir(d).ok()) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_str().and_then(atomic_target) == Some(name)
            && let Ok(meta) = entry.metadata()
            && meta.is_file()
            && let Ok(modified) = meta.modified()
            && modified.elapsed().is_ok_and(|age| age >= TEMP_TTL)
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

pub(crate) fn write_atomic(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    use std::io::Write;
    // Each writer owns its temporary file, including across processes.
    let nonce = getrandom::u64().map_err(|e| std::io::Error::other(e.to_string()))?;
    let tmp = path.with_added_extension(format!("{nonce:016x}.tmp"));
    let mut file = std::fs::File::create_new(&tmp)?;
    let result = file.write_all(contents);
    drop(file);
    let result = result.and_then(|_| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

pub(crate) fn cache_dir() -> Option<PathBuf> {
    if std::env::var_os("KATANA_CONFIG_DIR").is_some_and(|d| !d.is_empty()) {
        return config_dir().map(|d| d.join("cache"));
    }
    if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Katana").join("cache"))
    } else {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        if cfg!(target_os = "macos") {
            home.map(|h| h.join("Library/Caches/Katana"))
        } else {
            std::env::var_os("XDG_CACHE_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| home.map(|h| h.join(".cache")))
                .map(|d| d.join("katana"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_recognizes_only_atomic_write_names() {
        assert_eq!(
            atomic_target("settings.json.0123456789abcdef.tmp"),
            Some("settings.json")
        );
        assert_eq!(atomic_target("settings.json.0123456789abcdeg.tmp"), None);
        assert_eq!(atomic_target("settings.json.tmp"), None);
        assert_eq!(
            atomic_target("settings.json.0123456789abcdef.tmp.bak"),
            None
        );
    }

    #[test]
    fn concurrent_writes_publish_one_complete_file() {
        let dir = std::env::temp_dir().join(format!("katana-write-{}", getrandom::u64().unwrap()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("history.log");
        let barrier = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for value in 0..4 {
                let (path, barrier) = (&path, &barrier);
                scope.spawn(move || {
                    barrier.wait();
                    write_atomic(path, &vec![value; 65536]).unwrap();
                });
            }
        });
        let data = std::fs::read(&path).unwrap();
        assert_eq!(data.len(), 65536);
        assert!(data.iter().all(|b| *b == data[0]));
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn round_trips_and_keeps_unknown_keys() {
        let mut settings = Settings::from_json(
            r#"{"detail_position":"bottom","detail_width":700,"detail_height":250,"restore_session":false,"future":1}"#,
        )
        .unwrap();
        assert_eq!(settings.detail_position, DetailPosition::Bottom);
        assert_eq!(settings.detail_width, 700.);
        assert_eq!(settings.detail_height, 250.);
        settings.set_detail_position(DetailPosition::Right);
        let reloaded = Settings::from_json(&settings.to_json()).unwrap();
        assert_eq!(reloaded.detail_position, DetailPosition::Right);
        assert_eq!(reloaded.detail_height, 250.);
        assert!(!reloaded.restore_session);
        assert_eq!(reloaded.extra.get("future"), Some(&json!(1)));
    }

    #[test]
    fn splits_and_tab_round_trip_with_limits() {
        let mut settings = Settings::default();
        assert_eq!(settings.split(SplitId::Sidebar), 240.);
        settings.set_split(SplitId::Sidebar, 5_000.);
        settings.set_split(SplitId::CommitFiles, 0.5);
        settings.detail_tab = DetailTab::Files;
        settings.diff_view = DiffView::SideBySide;
        let reloaded = Settings::from_json(&settings.to_json()).unwrap();
        assert_eq!(reloaded.diff_view, DiffView::SideBySide);
        assert_eq!(reloaded.split(SplitId::Sidebar), 480.);
        assert_eq!(reloaded.split(SplitId::CommitFiles), 0.5);
        assert_eq!(reloaded.split(SplitId::CommitChanges), 0.34);
        assert_eq!(reloaded.detail_tab, DetailTab::Files);
        let odd =
            Settings::from_json(r#"{"splits":{"composer":1,"bogus":3},"detail_tab":"x"}"#).unwrap();
        assert_eq!(odd.split(SplitId::Composer), 168.);
        assert_eq!(odd.detail_tab, DetailTab::Details);
    }

    #[test]
    fn bad_values_fall_back_to_defaults_or_limits() {
        let settings =
            Settings::from_json(r#"{"detail_position":"left","detail_width":10}"#).unwrap();
        assert_eq!(settings.detail_position, DetailPosition::Right);
        assert_eq!(settings.detail_width, MIN_DETAIL_WIDTH);
        assert!(Settings::from_json("[]").is_err());
        assert!(Settings::from_json("not json").is_err());
    }

    #[test]
    fn resizing_leaves_room_for_the_list() {
        let mut settings = Settings::default();
        settings.set_detail_size(5_000., 1_200.);
        assert_eq!(settings.detail_width, 1_200. - MIN_LIST_SIZE);
        settings.set_detail_size(10., 1_200.);
        assert_eq!(settings.detail_width, MIN_DETAIL_WIDTH);
        assert!(settings.dirty);
        settings.detail_position = DetailPosition::Bottom;
        settings.set_detail_size(400., 900.);
        assert_eq!(settings.detail_height, 400.);
        assert_eq!(settings.detail_width, MIN_DETAIL_WIDTH);
    }

    #[test]
    fn saves_to_the_config_file() {
        let dir = std::env::temp_dir().join(format!("katana-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut settings = Settings {
            path: Some(dir.join(FILE_NAME)),
            ..Settings::default()
        };
        settings.set_detail_position(DetailPosition::Bottom);
        let text = std::fs::read_to_string(dir.join(FILE_NAME)).unwrap();
        assert_eq!(
            Settings::from_json(&text).unwrap().detail_position,
            DetailPosition::Bottom
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
