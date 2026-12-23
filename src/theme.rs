//! Katana's color palette and small style helpers.
//!
//! Colors are stored as raw `0xRRGGBB` values so they can be passed directly to
//! `gpui::rgb`.

// "Katana Obsidian" (stitch_katana_git_ui_redesign/katana_design_system.md):
// graphite surfaces stepped by tone with hairline borders, with the Katana
// vermilion (assets/brand/ICON-README.md) as the primary for the brand,
// selection, focus and primary actions.
pub const PAPER: u32 = 0xe2e2e9;
/// The brand vermilion (also used for the HEAD label).
pub const BRAND: u32 = 0xe5484d;

/// Base surface: the commit table and other main panes.
pub const BG: u32 = 0x111318;
/// Sidebar, toolbars, pane headers (surface-container-low).
pub const BG_PANEL: u32 = 0x1a1b21;
/// Recessed wells: details panel, code and diff views (lowest).
pub const BG_PANEL_ALT: u32 = 0x0c0e13;
/// Buttons, menus and other raised controls (surface-container).
pub const BG_ELEVATED: u32 = 0x1e2025;
pub const BG_HOVER: u32 = 0x22242a;
/// Selected and active rows (surface-container-high).
pub const BG_SELECTED: u32 = 0x282a2f;
pub const BG_INPUT: u32 = 0x0c0e13;
/// Hairline outlines (outline-variant at low contrast).
pub const BORDER: u32 = 0x2a2d33;
pub const BORDER_STRONG: u32 = 0x3e484f;

pub const TEXT: u32 = PAPER;
pub const TEXT_MUTED: u32 = 0xa7b1ba;
pub const TEXT_DIM: u32 = 0x6f7a82;
/// Commit hashes, stash ids and other identifiers.
pub const HASH: u32 = 0xbdc8d1;
/// Text on an accent fill (on-primary).
pub const TEXT_ON_ACCENT: u32 = 0xffffff;

/// Primary: active branch, selection, focus rings, primary actions.
pub const ACCENT: u32 = BRAND;
pub const ACCENT_BRIGHT: u32 = 0xf0686c;
pub const ACCENT_SOFT: u32 = 0x3a1a20;
pub const PURPLE: u32 = 0xa78bfa;
pub const GREEN: u32 = 0x34d399;
/// Errors, deletions and destructive actions (graph-rose).
pub const RED: u32 = 0xfb7185;
pub const YELLOW: u32 = 0xfbbf24;
pub const CYAN: u32 = 0x38bdf8;
pub const ORANGE: u32 = 0xf1a02b;

/// Commit graph lanes and their ref labels.
pub const GRAPH_COLORS: [u32; 8] = [
    0x38bdf8, // graph-cyan
    0x34d399, // graph-emerald
    0xfbbf24, // graph-amber
    0xa78bfa, // graph-violet
    0xfb7185, // graph-rose
    0x2dd4bf, // teal
    0xfb923c, // orange
    0x818cf8, // indigo
];

pub const DIFF_ADD_BG: u32 = 0x0e2a22;
pub const DIFF_ADD_TEXT: u32 = 0x6ee7b7;
pub const DIFF_DEL_BG: u32 = 0x3a1219;
pub const DIFF_DEL_TEXT: u32 = 0xfda4af;
pub const DIFF_HUNK_BG: u32 = 0x10222f;
// Hunk headers stay cyan: a red header would read as a deletion.
pub const DIFF_HUNK_TEXT: u32 = 0x8ed5ff;
pub const DIFF_META_BG: u32 = 0x111318;
pub const DIFF_META_TEXT: u32 = TEXT_DIM;

pub const TOAST_ERROR_BG: u32 = 0x3a1219;
pub const TOAST_ERROR_BORDER: u32 = 0x7f1d2d;
pub const TOAST_OK_BG: u32 = 0x0e2a22;
pub const TOAST_OK_BORDER: u32 = 0x1f6b52;

pub const TAB_ACTIVE_BG: u32 = 0x282a2f;

pub fn graph_color(lane: usize) -> u32 {
    GRAPH_COLORS[lane % GRAPH_COLORS.len()]
}

pub const UI_FONT: &str = "IBM Plex Sans";
pub const MONO_FONT: &str = "Lilex";

/// Blend `a` toward `b` by `t` (0 = a, 1 = b).
pub fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |shift: u32| {
        let x = ((a >> shift) & 0xff) as f32;
        let y = ((b >> shift) & 0xff) as f32;
        ((x + (y - x) * t).round() as u32) << shift
    };
    ch(16) | ch(8) | ch(0)
}

/// Background, border and text colors of a colored label (ref badges, the
/// current-branch pill, active toggles): no fill, a border in the color, and
/// the color lightened toward paper for the text, so it stays readable on
/// any row background.
pub fn badge_colors(color: u32) -> (gpui::Hsla, u32, u32) {
    (gpui::transparent_black(), color, mix(color, PAPER, 0.45))
}
