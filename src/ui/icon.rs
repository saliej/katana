//! The Katana icon set (`assets/brand`), embedded into the binary.
//!
//! UI icons are 24x24 stroke glyphs drawn with `currentColor`; GPUI renders
//! them as a mask tinted with the element's text color, so they follow the
//! surrounding text the same way the SVGs do in a browser.

use std::borrow::Cow;

use gpui::{AssetSource, Pixels, SharedString, Styled, Svg, img, rgb, svg};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Branch,
    Commit,
    Diff,
    History,
    Tag,
    Stash,
    Remote,
    Push,
    Pull,
    Conflict,
    Repository,
    Settings,
}

impl Icon {
    pub fn path(self) -> &'static str {
        match self {
            Icon::Branch => "icons/branch.svg",
            Icon::Commit => "icons/commit.svg",
            Icon::Diff => "icons/diff.svg",
            Icon::History => "icons/history.svg",
            Icon::Tag => "icons/tag.svg",
            Icon::Stash => "icons/stash.svg",
            Icon::Remote => "icons/remote.svg",
            Icon::Push => "icons/push.svg",
            Icon::Pull => "icons/pull.svg",
            Icon::Conflict => "icons/conflict.svg",
            Icon::Repository => "icons/repository.svg",
            Icon::Settings => "icons/settings.svg",
        }
    }
}

/// A UI icon at `size`, tinted with `color` (a `0xRRGGBB` theme value).
pub fn icon(icon: Icon, size: Pixels, color: u32) -> Svg {
    svg()
        .path(icon.path())
        .size(size)
        .flex_none()
        .text_color(rgb(color))
}

/// The full-color brand mark (vermilion sun, blade and guard).
pub fn brand_mark(size: Pixels) -> gpui::Img {
    img(MARK_PATH).size(size).flex_none()
}

/// The app icon (sun, blade, guard and handle on an ink tile).
pub fn app_icon(size: Pixels) -> gpui::Img {
    img(APP_ICON_PATH).size(size).flex_none()
}

pub const MARK_PATH: &str = "brand/katana-mark.svg";
pub const APP_ICON_PATH: &str = "brand/katana-app-icon.svg";

/// Embedded assets served to GPUI's `svg()` and `img()` elements.
pub struct Assets;

const EMBEDDED: &[(&str, &[u8])] = &[
    (
        "icons/branch.svg",
        include_bytes!("../../assets/brand/icons/branch.svg"),
    ),
    (
        "icons/commit.svg",
        include_bytes!("../../assets/brand/icons/commit.svg"),
    ),
    (
        "icons/diff.svg",
        include_bytes!("../../assets/brand/icons/diff.svg"),
    ),
    (
        "icons/history.svg",
        include_bytes!("../../assets/brand/icons/history.svg"),
    ),
    (
        "icons/tag.svg",
        include_bytes!("../../assets/brand/icons/tag.svg"),
    ),
    (
        "icons/stash.svg",
        include_bytes!("../../assets/brand/icons/stash.svg"),
    ),
    (
        "icons/remote.svg",
        include_bytes!("../../assets/brand/icons/remote.svg"),
    ),
    (
        "icons/push.svg",
        include_bytes!("../../assets/brand/icons/push.svg"),
    ),
    (
        "icons/pull.svg",
        include_bytes!("../../assets/brand/icons/pull.svg"),
    ),
    (
        "icons/conflict.svg",
        include_bytes!("../../assets/brand/icons/conflict.svg"),
    ),
    (
        "icons/repository.svg",
        include_bytes!("../../assets/brand/icons/repository.svg"),
    ),
    (
        "icons/settings.svg",
        include_bytes!("../../assets/brand/icons/settings.svg"),
    ),
    (
        MARK_PATH,
        include_bytes!("../../assets/brand/katana-mark-64.svg"),
    ),
    (
        APP_ICON_PATH,
        include_bytes!("../../assets/brand/katana-app-icon.svg"),
    ),
];

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        Ok(EMBEDDED
            .iter()
            .find(|(name, _)| *name == path)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(EMBEDDED
            .iter()
            .filter(|(name, _)| name.starts_with(path))
            .map(|(name, _)| SharedString::from(*name))
            .collect())
    }
}

/// The 128 px app icon, decoded at startup for the X11 window icon.
pub const WINDOW_ICON_PNG: &[u8] = include_bytes!("../../assets/brand/katana-app-icon-128.png");
