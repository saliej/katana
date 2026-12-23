use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=assets/brand/katana.ico");
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let (build, commit) = build_number(&manifest_dir);
    println!("cargo::rustc-env=KATANA_BUILD={build}");
    println!("cargo::rustc-env=KATANA_COMMIT={commit}");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_windows_resources(&manifest_dir, &build);
    }
}

/// The build number and short commit. `KATANA_BUILD_NUMBER` (and optionally
/// `KATANA_COMMIT`) override them, e.g. in CI; otherwise the build number is
/// the commit count of HEAD, which only grows along the main line.
fn build_number(manifest_dir: &Path) -> (String, String) {
    println!("cargo::rerun-if-env-changed=KATANA_BUILD_NUMBER");
    println!("cargo::rerun-if-env-changed=KATANA_COMMIT");
    let git = |args: &[&str]| -> Option<String> {
        let output = Command::new("git")
            .args(args)
            .current_dir(manifest_dir)
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
    };
    watch_git_head(manifest_dir, &git);
    let build = std::env::var("KATANA_BUILD_NUMBER")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| git(&["rev-list", "--count", "HEAD"]))
        .unwrap_or_else(|| "0".to_string());
    let commit = std::env::var("KATANA_COMMIT")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| git(&["rev-parse", "--short=7", "HEAD"]))
        .unwrap_or_else(|| "unknown".to_string());
    (build, commit)
}

/// Rerun when HEAD moves: a new commit, checkout or ref update.
fn watch_git_head(manifest_dir: &Path, git: &dyn Fn(&[&str]) -> Option<String>) {
    let resolve = |p: String| {
        let path = PathBuf::from(p);
        if path.is_absolute() {
            path
        } else {
            manifest_dir.join(path)
        }
    };
    let (Some(git_dir), Some(common_dir)) = (
        git(&["rev-parse", "--git-dir"]).map(resolve),
        git(&["rev-parse", "--git-common-dir"]).map(resolve),
    ) else {
        return;
    };
    let mut watched = vec![git_dir.join("HEAD"), common_dir.join("packed-refs")];
    if let Some(head_ref) = git(&["symbolic-ref", "-q", "HEAD"]) {
        watched.push(common_dir.join(head_ref));
    }
    // Cargo reruns on every build if a watched path is missing.
    for path in watched.into_iter().filter(|p| p.exists()) {
        println!("cargo::rerun-if-changed={}", path.display());
    }
}

/// Embed the app icon as resource 1 (what Explorer, the taskbar and GPUI's
/// window class use) and a version resource for the file properties. The
/// script uses an absolute icon path so it does not depend on how the
/// resource compiler resolves relative paths or include directories.
fn embed_windows_resources(manifest_dir: &Path, build: &str) {
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let icon = manifest_dir.join("assets/brand/katana.ico");
    let icon = icon.to_string_lossy().replace('\\', "/");
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let numeric = |key: &str| std::env::var(key).unwrap().parse::<u16>().unwrap_or(0);
    let (major, minor, patch) = (
        numeric("CARGO_PKG_VERSION_MAJOR"),
        numeric("CARGO_PKG_VERSION_MINOR"),
        numeric("CARGO_PKG_VERSION_PATCH"),
    );
    let build_field = build.parse::<u16>().unwrap_or(0);
    let rc = format!(
        r#"1 ICON "{icon}"

1 VERSIONINFO
FILEVERSION {major},{minor},{patch},{build_field}
PRODUCTVERSION {major},{minor},{patch},{build_field}
FILEFLAGSMASK 0x3f
FILEFLAGS 0x2
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "CompanyName", "Katana"
      VALUE "FileDescription", "Katana Git and Jujutsu client"
      VALUE "FileVersion", "{version} (build {build})"
      VALUE "ProductName", "Katana"
      VALUE "ProductVersion", "{version} (build {build})"
      VALUE "OriginalFilename", "katana.exe"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    let rc_path = out_dir.join("katana.rc");
    std::fs::write(&rc_path, rc).unwrap();
    let result = embed_resource::compile(&rc_path, embed_resource::NONE);
    if let Err(err) = result.manifest_optional() {
        println!("cargo::warning=could not embed Windows resources: {err}");
    }
}
