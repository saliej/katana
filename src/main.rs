#![cfg_attr(windows, windows_subsystem = "windows")]

mod add_remote;

mod app;

mod app_render;

mod askpass;

mod avatar;

mod commit_panel;

mod conflict;

mod conflict_view;

mod context_menu;

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
mod desktop_entry;

mod diff;

mod file_tree;

mod markdown;

mod repo_panels;

mod repo_render;

mod repo_sections;

mod repo_settings;

mod repo_view;

mod script;

mod session;

mod settings;

mod sidebar;

mod sidebar_tree;

mod split_view;

mod theme;

mod ui;

mod vcs;

mod version;

mod watcher;

use crate::app::{
    CloseTab, CommitChanges, DismissOverlay, KatanaApp, NewTab, NextCommit, NextTab, Palette,
    PaletteNextCategory, PrevCommit, PrevTab, Quit, Refresh, SelectTab1, SelectTab2, SelectTab3,
    SelectTab4, SelectTab5, SelectTab6, SelectTab7, SelectTab8, SelectTab9,
};
use crate::script::{ScriptConfig, ScriptSource};
use crate::ui::{
    Backspace, Copy, Cut, Delete, Down, End, Enter, Home, Left, Paste, Right, SelectAll,
    SelectDown, SelectLeft, SelectRight, SelectUp, Up,
};
use gpui::{App, AppContext, Bounds, KeyBinding, QuitMode, WindowBounds, WindowOptions, px, size};
use gpui_platform::application;
use std::borrow::Cow;
use std::path::PathBuf;

fn main() {
    // Started by git or ssh to ask for a credential (see askpass.rs).
    if let Some(prompt) = askpass::client_prompt() {
        std::process::exit(askpass::run_client(&prompt));
    }

    // CLI modes can reuse the caller's console without opening a new one.
    #[cfg(windows)]
    if std::env::args_os().skip(1).any(|arg| {
        matches!(
            arg.to_str(),
            Some("-h" | "--help" | "-V" | "--version" | "-s" | "--script" | "--control")
        )
    }) {
        use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        // SAFETY: The parent sentinel is valid even when there is no console to attach to.
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }

    let mut paths: Vec<PathBuf> = Vec::new();
    let mut show_help = false;
    let mut script_file: Option<PathBuf> = None;
    let mut control = false;
    let mut script_quit = false;

    // `args_os`: repository paths need not be valid UTF-8.
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        let Some(text) = arg.to_str() else {
            paths.push(PathBuf::from(arg));
            continue;
        };
        match text {
            "-h" | "--help" => show_help = true,
            "-V" | "--version" => {
                println!("katana {}", version::long());
                return;
            }
            "--script" | "-s" => match args.next() {
                Some(path) => script_file = Some(PathBuf::from(path)),
                None => {
                    eprintln!("katana: --script requires a file path");
                    std::process::exit(2);
                }
            },
            "--control" => control = true,
            "--script-quit" => script_quit = true,
            _ if text.starts_with('-') => {
                eprintln!("katana: ignoring unknown option {text}");
            }
            _ => paths.push(PathBuf::from(&arg)),
        }
    }

    let script_mode = control || script_file.is_some();

    if show_help {
        println!(
            "katana {} — a Git & Jujutsu client\n\n\
             USAGE:\n    katana [OPTIONS] [REPOSITORY]...\n\n\
             Opens each repository in its own tab. With no arguments, the current\n\
             directory (or its containing repository) is opened.\n\n\
             OPTIONS:\n\
             \x20   -h, --help             Show this help\n\
             \x20   -V, --version          Show the version and build number\n\
             \x20   -s, --script <FILE>    Run UI control commands from FILE and print JSON results\n\
             \x20       --control          Read UI control commands from stdin (JSON responses on stdout)\n\
             \x20       --script-quit      Exit once the script finishes and async work settles\n\n\
             Script commands: open, open-dialog, clone, init, close-tab, tab, tab-next, tab-prev,\n\
             section, detail-position, detail-size, context-menu, menu-run, menu-close,\n\
             diff-view, stage-hunk, unstage-hunk, discard-hunk, detail-tab, select-change, tree-toggle, tree-select,\n\
             settings-set, settings-toggle, settings-save, settings-reset, settings-remove, remote-test,\n\
             select-commit, select-next, select-prev, select-file, filter, message, amend,\n\
             commit, describe, jj-new, jj-squash, jj-undo, refresh, stage, unstage, stage-all,\n\
             unstage-all, discard, restore, checkout, checkout-detached, edit, abandon, delete-tag,\n\
             create-branch, create-branch-at, create-bookmark, create-tag, add-remote, remove-remote,\n\
             fetch-remote, prune-remote, cherry-pick, revert, reset, merge, rebase, continue-op,\n\
             abort-op, skip-op, duplicate, new-child, stash-push, stash-apply, stash-pop, stash-drop,\n\
             stash-clear, fetch, pull, push, blame, file-history (async; follow with wait),\n\
             command-log, palette-open, palette-query, palette-select, palette-run, dialog-submit,\n\
             op-restore, op-revert, files-toggle, files-split, files-squash, push-dialog,
             push-option, search, search-clear, compare, compare-clear, rebase-i,
             rebase-action, rebase-move, rebase-message, conflict-choose, conflict-save,
             conflict-take, dialog-confirm, dialog-cancel, dialog-remember, wait, state, quit.",
            version::long()
        );
        return;
    }

    // With no paths, the previous session is restored and the current
    // directory's repository (if any) is added; scripts start empty.
    let startup = app::Startup {
        use_current_dir: paths.is_empty() && !script_mode,
        paths,
    };

    let script_source = if control {
        Some(ScriptSource::Stdin)
    } else {
        script_file.map(ScriptSource::File)
    };
    // Scripts (UI tests) never download avatars unless asked to.
    let avatar_network = !script_mode || std::env::var_os("KATANA_SCRIPT_AVATARS").is_some();
    let script_config = ScriptConfig {
        source: script_source,
        quit_on_end: script_quit,
    };

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    desktop_entry::ensure_installed(APP_ID);

    application()
        .with_assets(ui::icon::Assets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            register_fonts(cx);
            bind_keys(cx);
            cx.set_global(settings::Settings::load());
            cx.set_global(avatar::Avatars::new(avatar_network));
            cx.on_app_quit(|cx| {
                vcs::terminate_active_children();
                // A splitter drag released outside the view is saved here.
                cx.global_mut::<settings::Settings>().save_if_dirty();
                async {}
            })
            .detach();
            let bounds = Bounds::centered(None, size(px(1440.), px(880.)), cx);
            let opened = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    // Matches `katana.desktop`, which supplies the icon on Wayland.
                    app_id: Some(APP_ID.to_string()),
                    icon: window_icon(),
                    ..Default::default()
                },
                move |window, cx| {
                    let handle = window.window_handle();
                    let app = cx.new(move |cx| KatanaApp::new(cx, startup, script_config));
                    app.update(cx, |app, cx| app.attach_window(handle, cx));
                    let close_entity = app.clone();
                    window.on_window_should_close(cx, move |_window, cx| {
                        close_entity.update(cx, |app, cx| app.confirm_quit_if_busy(cx))
                    });
                    app
                },
            );
            // Without a window there is nothing to show; report why instead of
            // idling invisibly in the event loop.
            cx.spawn(async move |_| {
                if let Err(err) = opened.await {
                    eprintln!("katana: could not open the main window: {err:#}");
                    std::process::exit(1);
                }
            })
            .detach();
            cx.activate(true);
        });
}

const APP_ID: &str = "katana";

/// Decode the embedded app icon for platforms that take it per window (X11).
/// Wayland uses the desktop entry and Windows the exe icon resource instead.
fn window_icon() -> Option<std::sync::Arc<gpui::BgraImage>> {
    if !cfg!(any(target_os = "linux", target_os = "freebsd")) {
        return None;
    }
    let decoder = png::Decoder::new(std::io::Cursor::new(ui::icon::WINDOW_ICON_PNG));
    let mut reader = decoder.read_info().ok()?;
    let mut rgba = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut rgba).ok()?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    rgba.truncate(info.buffer_size());
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    gpui::BgraImage::from_bgra(info.width, info.height, rgba)
        .ok()
        .map(std::sync::Arc::new)
}

fn register_fonts(cx: &mut App) {
    let fonts: Vec<Cow<'static, [u8]>> = vec![
        Cow::Borrowed(include_bytes!("../assets/fonts/IBMPlexSans-Regular.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/IBMPlexSans-SemiBold.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/Lilex-Regular.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/Lilex-Bold.ttf").as_slice()),
    ];
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        eprintln!("katana: failed to load bundled fonts: {err:#}");
    }
}

#[cfg(target_os = "macos")]
const MOD: &str = "cmd";

#[cfg(not(target_os = "macos"))]
const MOD: &str = "ctrl";

fn kb<A: gpui::Action>(key: &str, action: A, context: Option<&str>) -> KeyBinding {
    // `KeyBinding::new` requires a `&'static str`; these bindings are created
    // once at startup, so leaking the few generated strings is intentional.
    let keystroke: &'static str = Box::leak(format!("{MOD}-{key}").into_boxed_str());
    KeyBinding::new(keystroke, action, context)
}

fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        kb("q", Quit, None),
        kb("p", Palette, None),
        kb("shift-p", Palette, None),
        kb("r", Refresh, None),
        kb("t", NewTab, None),
        kb("w", CloseTab, None),
        kb("tab", NextTab, None),
        kb("shift-tab", PrevTab, None),
        kb("1", SelectTab1, None),
        kb("2", SelectTab2, None),
        kb("3", SelectTab3, None),
        kb("4", SelectTab4, None),
        kb("5", SelectTab5, None),
        kb("6", SelectTab6, None),
        kb("7", SelectTab7, None),
        kb("8", SelectTab8, None),
        kb("9", SelectTab9, None),
        kb("enter", CommitChanges, None),
        kb("v", Paste, Some("TextInput")),
        kb("a", SelectAll, Some("TextInput")),
        kb("c", Copy, Some("TextInput")),
        kb("x", Cut, Some("TextInput")),
        KeyBinding::new("shift-left", SelectLeft, Some("TextInput")),
        KeyBinding::new("shift-right", SelectRight, Some("TextInput")),
        KeyBinding::new("shift-up", SelectUp, Some("TextInput")),
        KeyBinding::new("shift-down", SelectDown, Some("TextInput")),
        KeyBinding::new("up", PrevCommit, None),
        KeyBinding::new("down", NextCommit, None),
        KeyBinding::new("escape", DismissOverlay, None),
        KeyBinding::new("tab", PaletteNextCategory, None),
        // Text editing actions only while a Katana text input is focused.
        KeyBinding::new("backspace", Backspace, Some("TextInput")),
        KeyBinding::new("delete", Delete, Some("TextInput")),
        KeyBinding::new("left", Left, Some("TextInput")),
        KeyBinding::new("right", Right, Some("TextInput")),
        KeyBinding::new("up", Up, Some("TextInput")),
        KeyBinding::new("down", Down, Some("TextInput")),
        KeyBinding::new("home", Home, Some("TextInput")),
        KeyBinding::new("end", End, Some("TextInput")),
        KeyBinding::new("enter", Enter, Some("TextInput")),
        KeyBinding::new("enter", Enter, Some("Modal")),
    ]);
}
