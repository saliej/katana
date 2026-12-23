//! Linux desktop integration.
//!
//! Wayland has no per-window icon in GPUI: compositors look the icon up from
//! the desktop entry whose name matches the window's app id (`katana`). So on
//! startup Katana installs its own entry and icons under
//! `$XDG_DATA_HOME` (default `~/.local/share`) when they are missing or stale.
//! This is only for uninstalled runs (e.g. `cargo run`): an entry without our
//! marker, in the user's data dir or any `$XDG_DATA_DIRS` directory, means
//! Katana was installed (`script/install-linux.sh` or a package), so nothing
//! is written and a stale generated user entry, which would shadow a
//! system-wide install, is removed. Set `KATANA_NO_DESKTOP_ENTRY=1` to skip
//! this entirely.

use std::path::{Path, PathBuf};

const MARKER: &str = "X-Katana-Generated=true";
const ICON_SVG: &[u8] = include_bytes!("../assets/brand/katana-app-icon.svg");
const ICON_PNG_128: &[u8] = include_bytes!("../assets/brand/katana-app-icon-128.png");
const ICON_PNG_512: &[u8] = include_bytes!("../assets/brand/katana-app-icon-512.png");

pub fn ensure_installed(app_id: &str) {
    if std::env::var_os("KATANA_NO_DESKTOP_ENTRY").is_some() {
        return;
    }
    let Some(data_home) = data_home() else {
        return;
    };
    match install(&data_home, &system_data_dirs(&data_home), app_id) {
        Ok(true) => refresh_kde_cache(),
        Ok(false) => {}
        Err(err) => eprintln!("katana: could not install desktop entry: {err}"),
    }
}

/// Plasma resolves app ids through its sycoca cache, which otherwise picks up
/// a new entry only after a delay, so the first window would have no icon.
/// Other desktops watch the applications directory directly.
fn refresh_kde_cache() {
    if !std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.contains("KDE")) {
        return;
    }
    for tool in ["kbuildsycoca6", "kbuildsycoca5"] {
        let status = std::process::Command::new(tool)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        if status.is_ok() {
            return;
        }
    }
}

fn data_home() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
}

/// `$XDG_DATA_DIRS` (default `/usr/local/share:/usr/share`), minus the
/// user's own data dir.
fn system_data_dirs(data_home: &Path) -> Vec<PathBuf> {
    let dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_string());
    dirs.split(':')
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p != data_home)
        .collect()
}

/// Returns whether anything was written or removed.
fn install(data_home: &Path, system_dirs: &[PathBuf], app_id: &str) -> std::io::Result<bool> {
    let entry_name = format!("applications/{app_id}.desktop");
    let entry_path = data_home.join(&entry_name);
    let ours = match std::fs::read_to_string(&entry_path) {
        Ok(existing) => existing.contains(MARKER),
        Err(_) => true,
    };
    if !ours {
        // Installed for this user; the install provides the icons too.
        return Ok(false);
    }
    if system_dirs
        .iter()
        .any(|dir| dir.join(&entry_name).is_file())
    {
        // Installed system-wide; a generated user entry would shadow it.
        return match std::fs::remove_file(&entry_path) {
            Ok(()) => Ok(true),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(err),
        };
    }

    let icons = data_home.join("icons/hicolor");
    let mut changed = false;
    for (path, contents) in [
        (format!("scalable/apps/{app_id}.svg"), ICON_SVG),
        (format!("128x128/apps/{app_id}.png"), ICON_PNG_128),
        (format!("512x512/apps/{app_id}.png"), ICON_PNG_512),
    ] {
        changed |= write_if_changed(&icons.join(path), contents)?;
    }
    let exe = std::env::current_exe()?;
    changed |= write_if_changed(&entry_path, desktop_entry(app_id, &exe).as_bytes())?;
    Ok(changed)
}

fn desktop_entry(app_id: &str, exe: &Path) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Katana\n\
         GenericName=Git and Jujutsu client\n\
         Comment=A fast, modern Git and Jujutsu client with tabbed repositories\n\
         Exec={} %F\n\
         Icon={app_id}\n\
         Terminal=false\n\
         Categories=Development;RevisionControl;\n\
         StartupWMClass={app_id}\n\
         {MARKER}\n",
        quote_exec(&exe.to_string_lossy())
    )
}

/// Quote a path for the desktop entry `Exec` key.
fn quote_exec(path: &str) -> String {
    if path
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c))
    {
        return path.to_string();
    }
    // Inside quotes `"`, `` ` ``, `$` and `\` take a backslash, and the
    // string-value escaping then doubles that backslash in the file.
    let mut quoted = String::from("\"");
    for c in path.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            quoted.push_str("\\\\");
        }
        quoted.push(c);
    }
    quoted.push('"');
    // `%` is a field code prefix and must be doubled even inside quotes.
    quoted.replace('%', "%%")
}

fn write_if_changed(path: &Path, contents: &[u8]) -> std::io::Result<bool> {
    if std::fs::read(path).is_ok_and(|existing| existing == contents) {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Write then rename so the desktop database never sees a partial file.
    let tmp = path.with_extension("katana-tmp");
    std::fs::write(&tmp, contents)?;
    std::fs::rename(&tmp, path)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "katana-desktop-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn installs_entry_and_icons_and_respects_user_entries() {
        let dir = temp_dir("install");
        assert!(install(&dir, &[], "katana").unwrap());
        assert!(
            !install(&dir, &[], "katana").unwrap(),
            "second run must be a no-op"
        );
        let entry = std::fs::read_to_string(dir.join("applications/katana.desktop")).unwrap();
        assert!(entry.contains("Icon=katana\n"));
        assert!(entry.contains(MARKER));
        assert!(dir.join("icons/hicolor/scalable/apps/katana.svg").is_file());
        assert!(dir.join("icons/hicolor/512x512/apps/katana.png").is_file());

        // An entry without the marker belongs to the user or a package.
        let custom = "[Desktop Entry]\nName=Mine\n";
        std::fs::write(dir.join("applications/katana.desktop"), custom).unwrap();
        assert!(!install(&dir, &[], "katana").unwrap());
        let entry = std::fs::read_to_string(dir.join("applications/katana.desktop")).unwrap();
        assert_eq!(entry, custom);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn system_install_replaces_generated_user_entry() {
        let user = temp_dir("user");
        let system = temp_dir("system");
        assert!(install(&user, &[], "katana").unwrap());
        assert!(user.join("applications/katana.desktop").is_file());

        // A system-wide install appears: the generated user entry goes away
        // and nothing is written again.
        std::fs::create_dir_all(system.join("applications")).unwrap();
        std::fs::write(
            system.join("applications/katana.desktop"),
            "[Desktop Entry]\nName=Katana\n",
        )
        .unwrap();
        let system_dirs = [system.clone()];
        assert!(install(&user, &system_dirs, "katana").unwrap());
        assert!(!user.join("applications/katana.desktop").exists());
        assert!(!install(&user, &system_dirs, "katana").unwrap());
        let _ = std::fs::remove_dir_all(&user);
        let _ = std::fs::remove_dir_all(&system);
    }

    #[test]
    fn exec_paths_are_quoted() {
        assert_eq!(quote_exec("/usr/bin/katana"), "/usr/bin/katana");
        assert_eq!(
            quote_exec("/home/a b/100%/katana"),
            "\"/home/a b/100%%/katana\""
        );
        assert_eq!(quote_exec("/tmp/$x"), "\"/tmp/\\\\$x\"");
    }
}
