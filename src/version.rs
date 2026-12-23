//! Release identity: the Cargo version (a beta pre-release) plus the build
//! number and commit stamped in by `build.rs`.

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const BUILD: &str = env!("KATANA_BUILD");
pub const COMMIT: &str = env!("KATANA_COMMIT");

/// Short form for the title bar, e.g. `0.1.0-beta.1 (build 8)`.
pub fn display() -> String {
    format!("{VERSION} (build {BUILD})")
}

/// Full form for `--version`, e.g. `0.1.0-beta.1 (build 8, f5fa632)`.
pub fn long() -> String {
    format!("{VERSION} (build {BUILD}, {COMMIT})")
}

/// Window title for the active repository, if any.
pub fn window_title(repo: Option<&str>) -> String {
    match repo {
        Some(repo) => format!("Katana {} \u{2014} {repo}", display()),
        None => format!("Katana {}", display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_includes_beta_version_and_build() {
        assert!(VERSION.contains("-beta"), "still in beta: {VERSION}");
        assert!(!BUILD.is_empty());
        let title = window_title(Some("repo"));
        assert!(title.starts_with(&format!("Katana {VERSION} (build {BUILD})")));
        assert!(title.ends_with(" repo"));
        assert_eq!(window_title(None), format!("Katana {}", display()));
    }
}
