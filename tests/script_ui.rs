//! Integration test for Katana's scriptable UI control interface.
//!
//! Spawns the real application binary with `--script`, drives it through the
//! JSON command protocol, and asserts the UI state. Skipped when no display
//! server is available (the application needs a window).
use std::io::{BufRead, BufReader, Write};

use std::path::{Path, PathBuf};

use std::process::{Command, Stdio};

use std::time::{Duration, Instant};

use serde_json::Value;

fn display_available() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some()
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn path(&self) -> &Path {
        &self.path
    }
}

impl std::ops::Deref for TempDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for TempDir {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn temp_dir(tag: &str) -> TempDir {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = std::env::temp_dir().join(format!(
        "katana-uitest-{tag}-{}-{nanos}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    TempDir { path }
}

fn empty_config_path() -> &'static Path {
    use std::sync::OnceLock;
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        let path = std::env::temp_dir().join("katana-test-empty-config.toml");
        let _ = std::fs::write(&path, "");
        path
    })
    .as_path()
}

fn isolate_config(cmd: &mut Command) {
    let empty = empty_config_path();
    cmd.env("GIT_CONFIG_GLOBAL", empty)
        .env("GIT_CONFIG_SYSTEM", empty)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("JJ_CONFIG", empty);
}

fn git_cmd(dir: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir).args(args);
    isolate_config(&mut cmd);
    cmd
}

/// A fresh settings directory per test process.
fn test_config_dir() -> &'static Path {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("katana-test-config-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    })
}

fn katana_cmd() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_katana"));
    isolate_config(&mut cmd);
    // Tests must not install a desktop entry into the real home directory
    // or read/write the user's settings.
    cmd.env("KATANA_NO_DESKTOP_ENTRY", "1");
    cmd.env("KATANA_CONFIG_DIR", test_config_dir());
    cmd
}

fn run_git(dir: &Path, args: &[&str]) {
    let out = git_cmd(dir, args).output().expect("run git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn make_git_repo(tag: &str) -> TempDir {
    let dir = temp_dir(tag);
    run_git(&dir, &["init", "-q", "-b", "main"]);
    run_git(&dir, &["config", "user.email", "ui@test.local"]);
    run_git(&dir, &["config", "user.name", "UI Test"]);
    std::fs::write(dir.join("notes.txt"), "line one\nline two\n").unwrap();
    run_git(&dir, &["add", "."]);
    run_git(&dir, &["commit", "-qm", "Initial commit"]);
    std::fs::write(dir.join("notes.txt"), "line one\nline two\nline three\n").unwrap();
    std::fs::write(dir.join("untracked.txt"), "new file\n").unwrap();
    dir
}

fn make_git_repo_history(tag: &str) -> (TempDir, String) {
    let dir = temp_dir(tag);
    run_git(&dir, &["init", "-q", "-b", "main"]);
    run_git(&dir, &["config", "user.email", "ui@test.local"]);
    run_git(&dir, &["config", "user.name", "UI Test"]);
    std::fs::write(dir.join("notes.txt"), "base\n").unwrap();
    run_git(&dir, &["add", "."]);
    run_git(&dir, &["commit", "-qm", "Base commit"]);
    std::fs::write(dir.join("notes.txt"), "base\nmore\n").unwrap();
    run_git(&dir, &["add", "."]);
    run_git(&dir, &["commit", "-qm", "Add more"]);
    let out = git_cmd(&dir, &["rev-parse", "HEAD~1"])
        .output()
        .expect("git rev-parse");
    let base = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (dir, base)
}

fn make_git_conflict_repo(tag: &str) -> TempDir {
    let dir = temp_dir(tag);
    run_git(&dir, &["init", "-q", "-b", "main"]);
    run_git(&dir, &["config", "user.email", "ui@test.local"]);
    run_git(&dir, &["config", "user.name", "UI Test"]);
    std::fs::write(dir.join("file.txt"), "base\n").unwrap();
    run_git(&dir, &["add", "."]);
    run_git(&dir, &["commit", "-qm", "Base"]);
    run_git(&dir, &["switch", "-c", "feature"]);
    std::fs::write(dir.join("file.txt"), "feature\n").unwrap();
    run_git(&dir, &["commit", "-qam", "Feature"]);
    run_git(&dir, &["switch", "main"]);
    std::fs::write(dir.join("file.txt"), "main\n").unwrap();
    run_git(&dir, &["commit", "-qam", "Main"]);
    dir
}

fn read_line_value(reader: &mut BufReader<std::process::ChildStdout>) -> Value {
    let mut line = String::new();
    reader.read_line(&mut line).expect("read response line");
    serde_json::from_str(line.trim())
        .unwrap_or_else(|e| panic!("invalid JSON response `{}`: {e}", line.trim()))
}

fn parse_lines(output: &str) -> Vec<Value> {
    output
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|line| {
            serde_json::from_str(line).unwrap_or_else(|e| panic!("invalid JSON line `{line}`: {e}"))
        })
        .collect()
}

/// Kills the app if the test fails, so no window is left waiting (and
/// holding the test runner's output open).
struct KillOnPanic(u32);

impl Drop for KillOnPanic {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        #[cfg(unix)]
        let _ = Command::new("kill")
            .args(["-9", &self.0.to_string()])
            .status();
        #[cfg(windows)]
        let _ = Command::new("taskkill")
            .args(["/F", "/T", "/PID", &self.0.to_string()])
            .status();
    }
}

fn wait_with_timeout(mut child: std::process::Child, timeout: Duration) -> std::process::Output {
    let start = Instant::now();
    loop {
        match child.try_wait().expect("try_wait") {
            Some(_) => {
                return child.wait_with_output().expect("wait_with_output");
            }
            None => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("katana did not exit within {timeout:?}");
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }
}

#[test]
fn scripted_ui_controls_real_app() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }

    let repo = make_git_repo("script");
    let scripts_dir = temp_dir("scripts");
    let script_path = scripts_dir.path().join("ui.script");
    let script = format!(
        concat!(
            "open {}\n",
            "wait\n",
            "state\n",
            "section changes\n",
            "select-file notes.txt\n",
            "wait\n",
            "state\n",
            "message Scripted integration commit\n",
            "stage notes.txt\n",
            "wait\n",
            "state\n",
            "commit\n",
            "wait\n",
            "state\n",
            "palette-open\n",
            "palette-query open repository\n",
            "state\n",
            "palette-close\n",
            "quit\n",
        ),
        repo.display()
    );
    std::fs::write(&script_path, script).unwrap();

    let child = katana_cmd()
        .arg("--script")
        .arg(&script_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana");

    let output = wait_with_timeout(child, Duration::from_secs(30));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "katana exited with {:?}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );

    let responses = parse_lines(&stdout);
    assert!(
        responses.len() >= 14,
        "expected at least 14 responses, got {}:\n{stdout}",
        responses.len()
    );
    for response in &responses {
        assert_eq!(
            response.get("ok").and_then(Value::as_bool),
            Some(true),
            "command failed: {response}"
        );
    }

    let states: Vec<&Value> = responses
        .iter()
        .filter_map(|r| r.get("result"))
        .filter(|r| r.get("tabs").is_some())
        .collect();
    assert_eq!(states.len(), 5, "expected five state snapshots");

    // 1. Freshly opened repo: one tab, open changes, history loaded.
    let first = &states[0];
    assert_eq!(first["active"], 0);
    let tabs = first["tabs"].as_array().unwrap();
    assert_eq!(tabs.len(), 1);
    let tab = &tabs[0];
    assert_eq!(tab["kind"], "GIT");
    assert_eq!(tab["loaded"], true);
    assert_eq!(tab["section"], "history");
    assert_eq!(tab["commits"].as_array().unwrap().len(), 1);
    assert_eq!(tab["commits"][0]["summary"], "Initial commit");
    let files = tab["files"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    assert!(
        files
            .iter()
            .any(|f| f["path"] == "notes.txt" && f["status"] == "M" && f["unstaged"] == true)
    );
    assert!(
        files
            .iter()
            .any(|f| f["path"] == "untracked.txt" && f["status"] == "?")
    );

    // 2. Changes section selected file and loaded its diff.
    let second = &states[1];
    let tab = &second["tabs"][0];
    assert_eq!(tab["section"], "changes");
    assert_eq!(tab["selected_file"], "notes.txt");
    assert!(
        tab["diff_lines"].as_u64().unwrap() >= 5,
        "expected diff lines, got {:?}",
        tab["diff_lines"]
    );

    // 3. After staging, notes.txt is staged and the message is retained.
    let third = &states[2];
    let tab = &third["tabs"][0];
    assert_eq!(tab["message"], "Scripted integration commit");
    let notes = tab["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == "notes.txt")
        .unwrap();
    assert_eq!(notes["staged"], true);
    assert_eq!(notes["unstaged"], false);

    // 4. After committing: new commit exists, message cleared, only untracked left.
    let fourth = &states[3];
    let tab = &fourth["tabs"][0];
    assert_eq!(tab["commits"].as_array().unwrap().len(), 2);
    assert_eq!(tab["commits"][0]["summary"], "Scripted integration commit");
    assert_eq!(tab["message"], "");
    let files = tab["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["path"], "untracked.txt");

    // The real git repository contains the commit created through the UI.
    let log = git_cmd(&repo, &["log", "--oneline", "-1"])
        .output()
        .expect("git log");
    let log_text = String::from_utf8_lossy(&log.stdout);
    assert!(
        log_text.contains("Scripted integration commit"),
        "unexpected git log: {log_text}"
    );

    // The palette query should show the matching command, and closing restores the app.
    let palette_state = responses
        .iter()
        .filter_map(|r| r.get("result"))
        .find(|r| r["overlay"]["type"] == "palette")
        .expect("palette state snapshot");
    let items = palette_state["overlay"]["items"].as_array().unwrap();
    assert!(
        items.iter().any(|i| i["label"]
            .as_str()
            .unwrap_or("")
            .contains("Open repository")),
        "palette items: {items:?}"
    );

    // Interactive stdin control: drive a second instance through `--script-quit`.
    let repo2 = make_git_repo("control");
    let mut child = katana_cmd()
        .arg("--control")
        .arg("--script-quit")
        .arg(repo2.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana --control");
    let _kill = KillOnPanic(child.id());
    {
        let stdin = child.stdin.as_mut().unwrap();
        writeln!(stdin, "wait").unwrap();
        writeln!(stdin, "state").unwrap();
        writeln!(stdin, "section changes").unwrap();
        writeln!(stdin, "stage untracked.txt").unwrap();
        writeln!(stdin, "wait").unwrap();
        writeln!(stdin, "state").unwrap();
        stdin.flush().unwrap();
    }
    // Close stdin so the process exits after its queue drains and work settles.
    drop(child.stdin.take());

    let output = wait_with_timeout(child, Duration::from_secs(30));
    assert!(
        output.status.success(),
        "control mode failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let responses = parse_lines(&stdout);
    let states: Vec<&Value> = responses
        .iter()
        .filter_map(|r| r.get("result"))
        .filter(|r| r.get("tabs").is_some())
        .collect();
    assert!(states.len() >= 2, "expected control states, got: {stdout}");
    let last_tab = &states[states.len() - 1]["tabs"][0];
    let tracked = last_tab["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == "untracked.txt")
        .unwrap();
    assert_eq!(tracked["staged"], true);
    assert!(responses.iter().any(|r| r["result"] == "script-complete"));
}

#[test]
fn scripted_ui_extended_features() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }

    let (repo, base) = make_git_repo_history("extended");
    let clone_root = temp_dir("clone-target");
    let clone_dest = clone_root.join("cloned-repo");
    let init_root = temp_dir("init-target");
    let init_dir = init_root.join("new-repo");
    let script_path = clone_root.join("extended.script");
    let script = format!(
        concat!(
            "open {repo}\n",
            "wait\n",
            "create-branch-at feature {base}\n",
            "wait\n",
            "create-tag v1 {base}\n",
            "wait\n",
            "add-remote origin https://example.com/demo.git\n",
            "wait\n",
            "create-tag v0 HEAD\n",
            "wait\n",
            "state\n",
            "blame notes.txt\n",
            "wait\n",
            "state\n",
            "dialog-cancel\n",
            "file-history notes.txt\n",
            "wait\n",
            "state\n",
            "dialog-cancel\n",
            "command-log\n",
            "state\n",
            "dialog-cancel\n",
            "palette-open\n",
            "palette-query clone repository\n",
            "state\n",
            "palette-close\n",
            "section remotes\n",
            "wait\n",
            "state\n",
            "revert HEAD\n",
            "wait\n",
            "state\n",
            "reset HEAD~1 hard\n",
            "wait\n",
            "dialog-confirm\n",
            "wait\n",
            "state\n",
            "clone {repo} {clone_dest}\n",
            "wait\n",
            "state\n",
            "init {init_dir} git\n",
            "wait\n",
            "state\n",
            "quit\n",
        ),
        repo = repo.display(),
        base = base,
        clone_dest = clone_dest.display(),
        init_dir = init_dir.display(),
    );
    std::fs::write(&script_path, script).unwrap();

    let child = katana_cmd()
        .arg("--script")
        .arg(&script_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana");
    let output = wait_with_timeout(child, Duration::from_secs(40));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "katana exited with {:?}\nstderr:\n{}\nstdout tail:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
        &stdout[stdout.len().saturating_sub(2000)..]
    );
    let responses = parse_lines(&stdout);
    for response in &responses {
        assert_eq!(
            response.get("ok").and_then(Value::as_bool),
            Some(true),
            "command failed: {response}"
        );
    }

    let states: Vec<&Value> = responses
        .iter()
        .filter_map(|r| r.get("result"))
        .filter(|r| r.get("tabs").is_some())
        .collect();
    assert!(
        states.len() >= 10,
        "expected many state snapshots, got {}",
        states.len()
    );

    // 1. Tags, branch-at, remote and command log wiring.
    let first = states[0];
    let tab = &first["tabs"][0];
    assert!(tab["tags"].as_array().unwrap().iter().any(|t| t == "v0"));
    assert!(tab["tags"].as_array().unwrap().iter().any(|t| t == "v1"));
    assert!(
        tab["branches"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["name"] == "feature")
    );
    assert_eq!(tab["remotes"][0]["name"], "origin");
    assert_eq!(
        tab["remotes"][0]["fetch_url"],
        "https://example.com/demo.git"
    );

    // 2. Blame overlay loaded lines from the file.
    let blame = states[1]["overlay"].clone();
    assert_eq!(blame["type"], "blame");
    assert_eq!(blame["path"], "notes.txt");
    assert_eq!(blame["lines"], 2);
    assert_eq!(blame["first"]["content"], "base");

    // 3. File history overlay lists commits touching the file.
    let history = states[2]["overlay"].clone();
    assert_eq!(history["type"], "file_history");
    assert!(history["commits"].as_u64().unwrap() >= 2);

    // 4. Command log overlay captured the git commands we executed.
    let log = states[3]["overlay"].clone();
    assert_eq!(log["type"], "command_log");
    assert!(log["count"].as_u64().unwrap() > 5);
    assert!(
        log["commands"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["command"].as_str().unwrap_or("").contains("tag"))
    );

    // 5. Palette exposes the new clone command.
    let palette = states[4]["overlay"].clone();
    assert_eq!(palette["type"], "palette");
    assert!(palette["items"].as_array().unwrap().iter().any(|i| {
        i["label"]
            .as_str()
            .unwrap_or("")
            .contains("Clone repository")
    }));

    // 6. Remotes section.
    assert_eq!(states[5]["tabs"][0]["section"], "remotes");

    // 7. Revert created a revert commit, then hard reset restored history.
    let reverted = &states[6];
    assert!(
        reverted["tabs"][0]["commits"][0]["summary"]
            .as_str()
            .unwrap_or("")
            .starts_with("Revert")
    );
    let reset = &states[7];
    assert_eq!(reset["tabs"][0]["commits"].as_array().unwrap().len(), 2);
    assert_eq!(reset["tabs"][0]["commits"][0]["summary"], "Add more");

    // 8. Clone opened a second tab for the new repository.
    let cloned = &states[8];
    assert_eq!(cloned["tabs"].as_array().unwrap().len(), 2);
    assert_eq!(cloned["active"], 1);
    assert_eq!(cloned["tabs"][1]["commits"].as_array().unwrap().len(), 2);
    assert!(clone_dest.join(".git").is_dir());

    // 9. Init created a repository in a new folder and opened it.
    let initialized = &states[9];
    assert_eq!(initialized["tabs"].as_array().unwrap().len(), 3);
    assert_eq!(initialized["active"], 2);
    assert_eq!(initialized["tabs"][2]["kind"], "GIT");
    assert_eq!(initialized["tabs"][2]["loaded"], true);
    assert!(init_dir.join(".git").is_dir());

    // Verify the repository on disk reflects the scripted operations.
    let tags = git_cmd(&repo, &["tag", "-l"]).output().unwrap();
    let tags = String::from_utf8_lossy(&tags.stdout);
    assert!(tags.contains("v0") && tags.contains("v1"), "tags: {tags}");
    let branches = git_cmd(&repo, &["branch", "-l"]).output().unwrap();
    assert!(String::from_utf8_lossy(&branches.stdout).contains("feature"));
    let remotes = git_cmd(&repo, &["remote", "-v"]).output().unwrap();
    assert!(String::from_utf8_lossy(&remotes.stdout).contains("https://example.com/demo.git"));
}

#[test]
fn scripted_ui_conflict_abort_requires_confirmation() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let repo = make_git_conflict_repo("conflict-ui");
    let scripts = temp_dir("conflict-scripts");
    let script_path = scripts.path().join("conflict.script");
    let script = format!(
        concat!(
            "open {repo}\n",
            "wait\n",
            "state\n",
            "merge feature\n",
            "wait\n",
            "state\n",
            "abort-op\n",
            "wait\n",
            "state\n",
            "dialog-confirm\n",
            "wait\n",
            "state\n",
            "quit\n",
        ),
        repo = repo.display(),
    );
    std::fs::write(&script_path, script).unwrap();
    let child = katana_cmd()
        .arg("--script")
        .arg(&script_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana");
    let output = wait_with_timeout(child, Duration::from_secs(30));
    assert!(
        output.status.success(),
        "katana failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let responses = parse_lines(&String::from_utf8_lossy(&output.stdout));
    for response in &responses {
        assert_eq!(
            response.get("ok").and_then(Value::as_bool),
            Some(true),
            "command failed: {response}"
        );
    }
    let states: Vec<&Value> = responses
        .iter()
        .filter_map(|r| r.get("result"))
        .filter(|r| r.get("tabs").is_some())
        .collect();
    assert!(states.len() >= 4, "states: {states:?}");
    assert_eq!(states[0]["tabs"][0]["in_progress"], Value::Null);
    assert_eq!(states[1]["tabs"][0]["in_progress"], "merge");
    assert!(
        states[1]["tabs"][0]["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["status"] == "!"),
        "expected conflicted file: {}",
        states[1]["tabs"][0]["files"]
    );
    assert_eq!(states[2]["overlay"]["type"], "confirm");
    assert!(
        states[2]["overlay"]["title"]
            .as_str()
            .unwrap_or("")
            .contains("merge")
    );
    assert_eq!(states[3]["tabs"][0]["in_progress"], Value::Null);
    assert!(states[3]["tabs"][0]["files"].as_array().unwrap().is_empty());
}

#[test]
fn control_refresh_reloads_changed_file_diff() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let repo = make_git_repo("stale-diff");
    let mut child = katana_cmd()
        .arg("--control")
        .arg(repo.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana --control");
    let _kill = KillOnPanic(child.id());
    let mut stdin = child.stdin.take().expect("child stdin");
    let stdout = child.stdout.take().expect("child stdout");
    let mut reader = BufReader::new(stdout);

    let mut send = |command: &str| -> Value {
        writeln!(stdin, "{command}").unwrap();
        stdin.flush().unwrap();
        read_line_value(&mut reader)
    };

    let initial_wait = send("wait");
    assert_eq!(initial_wait["ok"], true, "wait: {initial_wait}");
    let _ = send("section changes");
    let _ = send("select-file notes.txt");
    let file_wait = send("wait");
    assert_eq!(file_wait["ok"], true);
    let first_state = send("state");
    let first_lines = first_state["result"]["tabs"][0]["diff_lines"]
        .as_u64()
        .expect("diff_lines in state");

    // Modify an already-modified file on disk without changing its status.
    {
        use std::io::Write as _;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(repo.path().join("notes.txt"))
            .unwrap();
        writeln!(file, "line four").unwrap();
        writeln!(file, "line five").unwrap();
        writeln!(file, "line six").unwrap();
    }

    assert_eq!(send("refresh")["ok"], true);
    let refresh_wait = send("wait");
    assert_eq!(refresh_wait["ok"], true);
    let second_state = send("state");
    let second_lines = second_state["result"]["tabs"][0]["diff_lines"]
        .as_u64()
        .expect("diff_lines after refresh");
    assert!(
        second_lines > first_lines,
        "file diff went stale after manual refresh: {first_lines} -> {second_lines}"
    );
    assert_eq!(send("quit")["ok"], true);
    drop(send);
    drop(stdin);
    let output = wait_with_timeout(child, Duration::from_secs(20));
    assert!(
        output.status.success(),
        "control mode failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(unix)]
#[test]
fn scripted_ui_quit_confirms_running_operation() {
    use std::os::unix::fs::PermissionsExt;

    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let repo = make_git_repo("quit-busy");
    let hook = repo.path().join(".git/hooks/pre-commit");
    std::fs::write(&hook, "#!/bin/sh\nsleep 2\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();

    let scripts = temp_dir("quit-scripts");
    let script_path = scripts.path().join("quit-busy.script");
    let script = format!(
        concat!(
            "open {repo}\n",
            "wait\n",
            "stage-all\n",
            "wait\n",
            "message Hook commit\n",
            "commit\n",
            "quit\n",
            "state\n",
            "dialog-cancel\n",
            "wait\n",
            "state\n",
            "quit\n",
        ),
        repo = repo.display(),
    );
    std::fs::write(&script_path, script).unwrap();
    let child = katana_cmd()
        .arg("--script")
        .arg(&script_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana");
    let output = wait_with_timeout(child, Duration::from_secs(30));
    assert!(
        output.status.success(),
        "katana failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let responses = parse_lines(&String::from_utf8_lossy(&output.stdout));
    assert!(
        responses
            .iter()
            .any(|r| r["ok"] == true && r["result"]["confirm"] == "quit"),
        "quit should ask for confirmation while a commit hook is running: {responses:?}"
    );
    let states: Vec<&Value> = responses
        .iter()
        .filter_map(|r| r.get("result"))
        .filter(|r| r.get("tabs").is_some())
        .collect();
    assert!(
        states.iter().any(|s| {
            s["overlay"]["type"] == "confirm"
                && s["overlay"]["title"]
                    .as_str()
                    .unwrap_or("")
                    .contains("Quit while an operation is running")
        }),
        "expected quit confirmation overlay: {states:?}"
    );
    let last = states.last().expect("final state");
    assert_eq!(last["tabs"][0]["commits"].as_array().unwrap().len(), 2);
    assert_eq!(last["overlay"]["type"], "none");
}

#[cfg(unix)]
#[test]
fn scripted_ui_quit_dialog_quits_once_work_drains() {
    use std::os::unix::fs::PermissionsExt;

    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let repo = make_git_repo("quit-drain");
    let hook = repo.path().join(".git/hooks/pre-commit");
    std::fs::write(&hook, "#!/bin/sh\nsleep 2\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();

    let scripts = temp_dir("quit-drain-scripts");
    let script_path = scripts.path().join("quit-drain.script");
    // After `wait` the commit has finished, so the open quit dialog must
    // quit the app by itself; the trailing `state` is never answered.
    let script = format!(
        concat!(
            "open {repo}\n",
            "wait\n",
            "stage-all\n",
            "wait\n",
            "message Drain commit\n",
            "commit\n",
            "quit\n",
            "state\n",
            "wait\n",
            "state\n",
        ),
        repo = repo.display(),
    );
    std::fs::write(&script_path, script).unwrap();
    let child = katana_cmd()
        .arg("--script")
        .arg(&script_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana");
    let output = wait_with_timeout(child, Duration::from_secs(30));
    assert!(
        output.status.success(),
        "katana failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let responses = parse_lines(&String::from_utf8_lossy(&output.stdout));
    let states: Vec<&Value> = responses
        .iter()
        .filter_map(|r| r.get("result"))
        .filter(|r| r.get("tabs").is_some())
        .collect();
    assert_eq!(
        states.len(),
        1,
        "app should quit once the commit drains: {responses:?}"
    );
    let message = states[0]["overlay"]["message"].as_str().unwrap_or("");
    assert!(
        message.contains("Commit"),
        "quit dialog should name the running operation: {message:?}"
    );
    let log = git_cmd(repo.path(), &["log", "--format=%s", "-1"])
        .output()
        .expect("run git");
    assert_eq!(
        String::from_utf8_lossy(&log.stdout).trim(),
        "Drain commit",
        "the commit must have completed"
    );
}

#[test]
fn scripted_ui_title_shows_beta_version_and_build() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let repo = make_git_repo("title-version");
    let scripts = temp_dir("title-scripts");
    let script_path = scripts.path().join("title.script");
    let script = format!(
        "state\nopen {repo}\nwait\nstate\nquit\n",
        repo = repo.display()
    );
    std::fs::write(&script_path, script).unwrap();
    let child = katana_cmd()
        .arg("--script")
        .arg(&script_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana");
    let output = wait_with_timeout(child, Duration::from_secs(30));
    assert!(output.status.success());
    let responses = parse_lines(&String::from_utf8_lossy(&output.stdout));
    let states: Vec<&Value> = responses
        .iter()
        .filter_map(|r| r.get("result"))
        .filter(|r| r.get("tabs").is_some())
        .collect();
    let version = env!("CARGO_PKG_VERSION");
    assert!(version.contains("-beta"), "still in beta: {version}");
    let last = states.last().expect("final state");
    let title = last["title"].as_str().unwrap_or("");
    let repo_name = repo.path().file_name().unwrap().to_string_lossy();
    assert!(
        title.starts_with(&format!("Katana {version} (build ")) && title.ends_with(&*repo_name),
        "unexpected title {title:?}"
    );
    let build = title
        .split("(build ")
        .nth(1)
        .and_then(|rest| rest.split(')').next())
        .unwrap_or("");
    assert!(
        !build.is_empty() && build.chars().all(|c| c.is_ascii_digit()),
        "build number should be numeric: {title:?}"
    );
    assert!(last["version"].as_str().unwrap_or("").contains(build));
}

#[test]
fn scripted_ui_detail_panel_position_size_and_message_persist() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let repo = temp_dir("detail-panel");
    run_git(&repo, &["init", "-q", "-b", "main"]);
    run_git(&repo, &["config", "user.email", "ui@test.local"]);
    run_git(&repo, &["config", "user.name", "UI Test"]);
    let long_line = "word ".repeat(80);
    std::fs::write(repo.join("long.txt"), format!("{long_line}\n")).unwrap();
    run_git(&repo, &["add", "."]);
    run_git(
        &repo,
        &[
            "commit",
            "-qm",
            "Summary line",
            "-m",
            "First body paragraph explaining the change in detail.",
            "-m",
            "Second paragraph.",
        ],
    );
    let config = temp_dir("detail-panel-config");
    let run = |script: &str| -> Vec<Value> {
        let scripts = temp_dir("detail-panel-scripts");
        let path = scripts.path().join("detail.script");
        std::fs::write(&path, script).unwrap();
        let child = katana_cmd()
            .env("KATANA_CONFIG_DIR", config.path())
            .arg("--script")
            .arg(&path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn katana");
        let output = wait_with_timeout(child, Duration::from_secs(30));
        assert!(
            output.status.success(),
            "katana failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        parse_lines(&String::from_utf8_lossy(&output.stdout))
            .into_iter()
            .filter_map(|r| r.get("result").cloned())
            .filter(|r| r.get("tabs").is_some())
            .collect()
    };

    let states = run(&format!(
        concat!(
            "state\n",
            "open {repo}\n",
            "wait\n",
            "state\n",
            "detail-position bottom\n",
            "detail-size 300\n",
            "state\n",
            "quit\n",
        ),
        repo = repo.display()
    ));
    assert_eq!(states[0]["settings"]["detail_position"], "right");
    let opened = &states[1]["tabs"][0];
    let message = opened["detail_message"].as_str().unwrap_or("");
    assert!(
        message.starts_with("Summary line") && message.contains("Second paragraph."),
        "full commit message should be loaded: {message:?}"
    );
    assert!(opened["detail_lines"].as_u64().unwrap_or(0) > 0);
    let changed = &states[2]["settings"];
    assert_eq!(changed["detail_position"], "bottom");
    assert_eq!(changed["detail_height"], 300.0);

    let saved = std::fs::read_to_string(config.path().join("settings.json")).unwrap();
    assert!(saved.contains("\"bottom\""), "settings not saved: {saved}");

    // A new instance starts with the saved layout.
    let states = run("state\nquit\n");
    assert_eq!(states[0]["settings"]["detail_position"], "bottom");
    assert_eq!(states[0]["settings"]["detail_height"], 300.0);
}

#[test]
fn scripted_ui_reopens_last_session() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let repo_a = make_git_repo("session-a");
    let repo_b = make_git_repo("session-b");
    let config = temp_dir("session-config");
    let run = |script: String| -> Vec<Value> {
        let scripts = temp_dir("session-scripts");
        let path = scripts.path().join("session.script");
        std::fs::write(&path, script).unwrap();
        let child = katana_cmd()
            .env("KATANA_CONFIG_DIR", config.path())
            .env("KATANA_SCRIPT_SESSION", "1")
            .arg("--script")
            .arg(&path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn katana");
        let output = wait_with_timeout(child, Duration::from_secs(30));
        assert!(
            output.status.success(),
            "katana failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        parse_lines(&String::from_utf8_lossy(&output.stdout))
            .into_iter()
            .filter_map(|r| r.get("result").cloned())
            .filter(|r| r.get("tabs").is_some())
            .collect()
    };
    let canonical = |p: &Path| p.canonicalize().unwrap().display().to_string();
    let tab_paths = |state: &Value| -> Vec<String> {
        state["tabs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["path"].as_str().unwrap().to_string())
            .collect()
    };

    // First run: open two repositories and leave the first one active.
    run(format!(
        "open {}\nwait\nopen {}\nwait\ntab 0\nquit\n",
        repo_a.display(),
        repo_b.display()
    ));
    let saved = std::fs::read_to_string(config.path().join("session.json")).unwrap();
    assert!(
        saved.contains("\"active\": 0"),
        "session not saved: {saved}"
    );

    // Second run: both come back in order, with the same active tab.
    let states = run("wait\nstate\nquit\n".to_string());
    let state = states.last().unwrap();
    assert_eq!(
        tab_paths(state),
        vec![canonical(repo_a.path()), canonical(repo_b.path())]
    );
    assert_eq!(state["active"], 0);

    // A repository that disappeared is skipped with a notice.
    std::fs::remove_dir_all(repo_b.path()).unwrap();
    let states = run("wait\nstate\nquit\n".to_string());
    let state = states.last().unwrap();
    assert_eq!(tab_paths(state), vec![canonical(repo_a.path())]);
    assert!(
        state["toasts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["message"]
                .as_str()
                .unwrap_or("")
                .contains("no longer exist")),
        "expected a missing-repository notice: {state}"
    );

    // Restoring can be turned off in the settings.
    std::fs::write(
        config.path().join("settings.json"),
        "{\"restore_session\": false}\n",
    )
    .unwrap();
    let states = run("state\nquit\n".to_string());
    assert!(
        states.last().unwrap()["tabs"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn scripted_ui_commit_context_menu_runs_actions() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let (repo, base) = make_git_repo_history("context-menu");
    let scripts = temp_dir("context-menu-scripts");
    let script_path = scripts.path().join("menu.script");
    let script = format!(
        concat!(
            "open {repo}\n",
            "wait\n",
            // On HEAD, merging/rebasing onto itself is disabled.
            "context-menu 0\n",
            "menu-run Merge into 'main'\n",
            "menu-run main > Copy Branch Name\n",
            // On the base commit: create a tag through the prompt.
            "context-menu {base}\n",
            "menu-run New Tag...\n",
            "dialog-submit from-menu\n",
            "wait\n",
            // Destructive actions still ask for confirmation.
            "context-menu {base}\n",
            "menu-run Reset 'main' to Here > Hard: discard all changes...\n",
            "state\n",
            "dialog-cancel\n",
            "wait\n",
            "state\n",
            "quit\n",
        ),
        repo = repo.display(),
        base = base,
    );
    std::fs::write(&script_path, script).unwrap();
    let child = katana_cmd()
        .arg("--script")
        .arg(&script_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana");
    let output = wait_with_timeout(child, Duration::from_secs(30));
    assert!(
        output.status.success(),
        "katana failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let responses = parse_lines(&String::from_utf8_lossy(&output.stdout));

    let head_menu = &responses[2]["result"];
    let labels: Vec<&str> = head_menu["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["label"].as_str())
        .collect();
    assert_eq!(
        labels.first(),
        Some(&"main"),
        "ref sub-menus come first: {labels:?}"
    );
    for expected in [
        "New Branch...",
        "New Tag...",
        "Cherry-pick Commit",
        "Copy Commit SHA",
    ] {
        assert!(labels.contains(&expected), "missing {expected}: {labels:?}");
    }
    assert_eq!(
        responses[3]["ok"], false,
        "merge into itself must be disabled"
    );
    assert_eq!(responses[4]["ok"], true);
    assert_eq!(responses[5]["result"]["commit"], base.as_str());

    let states: Vec<&Value> = responses
        .iter()
        .filter_map(|r| r.get("result"))
        .filter(|r| r.get("tabs").is_some())
        .collect();
    let confirm = &states[0]["overlay"];
    assert_eq!(confirm["type"], "confirm");
    assert_eq!(confirm["title"], "Hard reset");
    let last = states.last().unwrap();
    let tab = &last["tabs"][0];
    assert!(
        tab["tags"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t == "from-menu"),
        "tag created from the menu: {tab}"
    );
    // Cancelled: the reset did not happen, and menu actions close the menu.
    assert_eq!(tab["commits"].as_array().unwrap().len(), 2);
    assert!(tab["context_menu"].is_null());
    assert_eq!(last["overlay"]["type"], "none");
}

#[test]
fn scripted_ui_detail_tabs_show_changes_and_files() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let repo = temp_dir("detail-tabs");
    run_git(&repo, &["init", "-q", "-b", "main"]);
    run_git(&repo, &["config", "user.email", "ui@test.local"]);
    run_git(&repo, &["config", "user.name", "UI Test"]);
    std::fs::create_dir_all(repo.join("src/nested")).unwrap();
    std::fs::write(repo.join("src/nested/lib.rs"), "fn a() {}\nfn b() {}\n").unwrap();
    std::fs::write(repo.join("README.md"), "# Title\n").unwrap();
    std::fs::write(repo.join("image.bin"), b"\x89PNG\0\0\x01\x02").unwrap();
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-qm", "First"]);
    std::fs::write(repo.join("README.md"), "# Title\nMore\n").unwrap();
    std::fs::remove_file(repo.join("image.bin")).unwrap();
    run_git(&repo, &["add", "-A"]);
    run_git(&repo, &["commit", "-qm", "Second"]);

    let config = temp_dir("detail-tabs-config");
    let scripts = temp_dir("detail-tabs-scripts");
    let script_path = scripts.path().join("tabs.script");
    let script = format!(
        concat!(
            "open {repo}\n",
            "wait\n",
            "detail-tab changes\n",
            "wait\n",
            "select-change README.md\n",
            "state\n",
            "detail-tab files\n",
            "wait\n",
            "tree-toggle src\n",
            "tree-toggle src/nested\n",
            "tree-select src/nested/lib.rs\n",
            "wait\n",
            "state\n",
            // The older commit still has the binary file.
            "select-commit 1\n",
            "wait\n",
            "tree-select image.bin\n",
            "wait\n",
            "state\n",
            "quit\n",
        ),
        repo = repo.display(),
    );
    std::fs::write(&script_path, script).unwrap();
    let child = katana_cmd()
        .env("KATANA_CONFIG_DIR", config.path())
        .arg("--script")
        .arg(&script_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana");
    let output = wait_with_timeout(child, Duration::from_secs(30));
    assert!(
        output.status.success(),
        "katana failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let responses = parse_lines(&String::from_utf8_lossy(&output.stdout));
    assert!(
        responses.iter().all(|r| r["ok"] == true),
        "every command should succeed: {responses:?}"
    );
    let states: Vec<&Value> = responses
        .iter()
        .filter_map(|r| r.get("result"))
        .filter(|r| r.get("tabs").is_some())
        .collect();

    // Changes tab: the second commit's files with their status.
    let tab = &states[0]["tabs"][0];
    let files: Vec<(String, String)> = tab["detail_files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["path"].as_str().unwrap().to_string(),
                f["status"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert!(
        files.contains(&("README.md".to_string(), "M".to_string())),
        "{files:?}"
    );
    assert!(
        files.contains(&("image.bin".to_string(), "D".to_string())),
        "{files:?}"
    );
    let readme = files.iter().position(|(p, _)| p == "README.md").unwrap();
    assert_eq!(tab["change_view"]["index"], readme);
    assert_eq!(states[0]["settings"]["detail_tab"], "changes");

    // Files tab: the tree expands and shows a text file at the commit.
    let files_tab = &states[1]["tabs"][0]["files_tab"];
    let rows: Vec<&str> = files_tab["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        rows,
        ["src", "src/nested", "src/nested/lib.rs", "README.md"]
    );
    assert_eq!(files_tab["content"]["kind"], "text");
    assert_eq!(files_tab["content"]["lines"], 2);
    assert_eq!(files_tab["content"]["first"], "fn a() {}");

    // Moving to the older commit keeps the open folders; its binary file
    // is reported as binary.
    let older = &states[2]["tabs"][0]["files_tab"];
    assert!(
        older["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["path"] == "src/nested/lib.rs")
    );
    assert_eq!(older["content"]["kind"], "binary");
    assert_eq!(older["content"]["path"], "image.bin");
}

#[test]
fn scripted_ui_sidebar_tree_drives_the_main_view() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let repo = make_git_repo("sidebar");
    run_git(&repo, &["branch", "feature/alpha"]);
    run_git(&repo, &["branch", "feature/beta"]);
    run_git(&repo, &["tag", "v1.0"]);
    run_git(
        &repo,
        &["remote", "add", "origin", "https://example.invalid/r.git"],
    );
    // make_git_repo leaves a modified notes.txt: stash it.
    run_git(&repo, &["stash", "push", "-m", "parked work"]);
    let head = String::from_utf8_lossy(
        &git_cmd(&repo, &["rev-parse", "HEAD"])
            .output()
            .unwrap()
            .stdout,
    )
    .trim()
    .to_string();

    let config = temp_dir("sidebar-config");
    let scripts = temp_dir("sidebar-scripts");
    let script_path = scripts.path().join("sidebar.script");
    let script = format!(
        concat!(
            "open {repo}\n",
            "wait\n",
            "state\n",
            // Folders open and close.
            "sidebar-click folder:branches/feature\n",
            "state\n",
            // A branch shows its commit in All Commits.
            "section changes\n",
            "sidebar-click branch:feature/alpha\n",
            "state\n",
            // A stash shows its changes.
            "sidebar-click stash:0\n",
            "wait\n",
            "state\n",
            // Right-click menus carry the old panel actions.
            "sidebar-menu remote:origin\n",
            "menu-close\n",
            "sidebar-menu branch:feature/beta\n",
            "menu-run Delete...\n",
            "state\n",
            "dialog-cancel\n",
            // Double-click checks a branch out.
            "sidebar-click branch:feature/alpha 2\n",
            "wait\n",
            "state\n",
            // The filter narrows the tree.
            "sidebar-filter beta\n",
            "state\n",
            "quit\n",
        ),
        repo = repo.display(),
    );
    std::fs::write(&script_path, script).unwrap();
    let child = katana_cmd()
        .env("KATANA_CONFIG_DIR", config.path())
        .arg("--script")
        .arg(&script_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana");
    let output = wait_with_timeout(child, Duration::from_secs(30));
    assert!(
        output.status.success(),
        "katana failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let responses = parse_lines(&String::from_utf8_lossy(&output.stdout));
    assert!(
        responses.iter().all(|r| r["ok"] == true),
        "every command should succeed: {responses:?}"
    );
    let states: Vec<&Value> = responses
        .iter()
        .filter_map(|r| r.get("result"))
        .filter(|r| r.get("tabs").is_some())
        .collect();
    let keys = |state: &Value| -> Vec<String> {
        state["tabs"][0]["sidebar"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["key"].as_str().unwrap().to_string())
            .collect()
    };

    // Initial tree: sections, a collapsed feature folder, the remote.
    let initial = keys(states[0]);
    for key in [
        "section:branches",
        "folder:branches/feature",
        "branch:main",
        "section:remotes",
        "remote:origin",
        "section:tags",
        "section:stashes",
    ] {
        assert!(
            initial.contains(&key.to_string()),
            "missing {key}: {initial:?}"
        );
    }
    assert!(!initial.contains(&"branch:feature/alpha".to_string()));
    assert_eq!(
        states[0]["tabs"][0]["section"], "history",
        "All Commits is the default"
    );
    assert!(keys(states[1]).contains(&"branch:feature/alpha".to_string()));

    // Branch click: back to All Commits with its commit selected.
    let tab = &states[2]["tabs"][0];
    assert_eq!(tab["section"], "history");
    assert_eq!(tab["selected_commit"], head.as_str());
    assert_eq!(tab["sidebar_selected"], "branch:feature/alpha");

    // Stash click: the stash view lists the stashed file.
    let tab = &states[3]["tabs"][0];
    assert_eq!(tab["section"], "stashes");
    assert_eq!(tab["stash_view"]["files"][0], "notes.txt");

    // Remote menu, then deleting a branch asks for confirmation.
    let remote_menu = responses
        .iter()
        .find_map(|r| {
            r["result"]["items"]
                .as_array()
                .filter(|_| r["result"]["commit"] == "remote:origin")
        })
        .expect("remote menu");
    assert!(remote_menu.iter().any(|i| i["label"] == "Fetch 'origin'"));
    assert_eq!(states[4]["overlay"]["type"], "confirm");

    // Double-click checked out feature/alpha.
    assert_eq!(states[5]["tabs"][0]["head_label"], "feature/alpha");

    // Filtering keeps only matches (with their folders open).
    let filtered = keys(states[6]);
    assert!(
        filtered.contains(&"branch:feature/beta".to_string()),
        "{filtered:?}"
    );
    assert!(
        !filtered.contains(&"branch:main".to_string()),
        "{filtered:?}"
    );
}

#[test]
fn scripted_ui_local_changes_split_sides_and_compose_messages() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let repo = make_git_repo("local-changes");
    // notes.txt: one staged line, then one more unstaged line on top.
    run_git(&repo, &["add", "notes.txt"]);
    std::fs::write(
        repo.join("notes.txt"),
        "line one\nline two\nline three\nline four\n",
    )
    .unwrap();

    let scripts = temp_dir("local-changes-scripts");
    let script_path = scripts.path().join("lc.script");
    let script = format!(
        concat!(
            "open {repo}\n",
            "wait\n",
            "section changes\n",
            "select-file notes.txt staged\n",
            "wait\n",
            "state\n",
            "select-file notes.txt unstaged\n",
            "wait\n",
            "state\n",
            "message Add line three\\n\\nThe body explains why.\n",
            "state\n",
            "commit\n",
            "wait\n",
            "state\n",
            "quit\n",
        ),
        repo = repo.display(),
    );
    std::fs::write(&script_path, script).unwrap();
    let child = katana_cmd()
        .arg("--script")
        .arg(&script_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana");
    let output = wait_with_timeout(child, Duration::from_secs(30));
    assert!(
        output.status.success(),
        "katana failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let responses = parse_lines(&String::from_utf8_lossy(&output.stdout));
    assert!(
        responses.iter().all(|r| r["ok"] == true),
        "every command should succeed: {responses:?}"
    );
    let states: Vec<&Value> = responses
        .iter()
        .filter_map(|r| r.get("result"))
        .filter(|r| r.get("tabs").is_some())
        .collect();

    // The staged side shows only the staged line, the unstaged side only
    // the line added on top.
    let staged = &states[0]["tabs"][0];
    assert_eq!(staged["selected_side"], "staged");
    let staged_diff = staged["diff_text"].as_str().unwrap();
    assert!(staged_diff.contains("+line three"), "{staged_diff}");
    assert!(!staged_diff.contains("+line four"), "{staged_diff}");
    let unstaged = &states[1]["tabs"][0];
    assert_eq!(unstaged["selected_side"], "unstaged");
    let unstaged_diff = unstaged["diff_text"].as_str().unwrap();
    assert!(unstaged_diff.contains("+line four"), "{unstaged_diff}");
    assert!(!unstaged_diff.contains("+line three"), "{unstaged_diff}");
    assert_eq!(
        states[2]["tabs"][0]["message"],
        "Add line three\n\nThe body explains why."
    );

    // Summary and description become the subject and body.
    let log = git_cmd(&repo, &["log", "-1", "--format=%s|%b"])
        .output()
        .expect("git log");
    let log = String::from_utf8_lossy(&log.stdout);
    assert_eq!(log.trim(), "Add line three|The body explains why.");
}

#[test]
fn scripted_ui_stages_unstages_and_discards_hunks() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let repo = temp_dir("hunks-ui");
    run_git(&repo, &["init", "-q", "-b", "main"]);
    run_git(&repo, &["config", "user.email", "ui@test.local"]);
    run_git(&repo, &["config", "user.name", "UI Test"]);
    let base: String = (1..=30).map(|n| format!("line {n}\n")).collect();
    std::fs::write(repo.join("f.txt"), &base).unwrap();
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-qm", "Base"]);
    let edited = base
        .replace("line 3\n", "line three\n")
        .replace("line 27\n", "line twenty-seven\n");
    std::fs::write(repo.join("f.txt"), &edited).unwrap();

    let scripts = temp_dir("hunks-ui-scripts");
    let script_path = scripts.path().join("hunks.script");
    let script = format!(
        concat!(
            "open {repo}\n",
            "wait\n",
            "section changes\n",
            "select-file f.txt unstaged\n",
            "wait\n",
            "stage-hunk 0\n",
            "wait\n",
            "state\n",
            "select-file f.txt staged\n",
            "wait\n",
            "unstage-hunk 0\n",
            "wait\n",
            "state\n",
            "select-file f.txt unstaged\n",
            "wait\n",
            "discard-hunk 1\n",
            "state\n",
            "dialog-confirm\n",
            "wait\n",
            "quit\n",
        ),
        repo = repo.display(),
    );
    std::fs::write(&script_path, script).unwrap();
    let child = katana_cmd()
        .arg("--script")
        .arg(&script_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana");
    let output = wait_with_timeout(child, Duration::from_secs(30));
    assert!(
        output.status.success(),
        "katana failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let responses = parse_lines(&String::from_utf8_lossy(&output.stdout));
    assert!(
        responses.iter().all(|r| r["ok"] == true),
        "every command should succeed: {responses:?}"
    );
    let states: Vec<&Value> = responses
        .iter()
        .filter_map(|r| r.get("result"))
        .filter(|r| r.get("tabs").is_some())
        .collect();
    let files = |state: &Value| -> Vec<(bool, bool)> {
        state["tabs"][0]["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| (f["staged"] == true, f["unstaged"] == true))
            .collect()
    };
    // After staging one hunk the file is partly staged ...
    assert_eq!(files(states[0]), [(true, true)]);
    // ... and unstaging it leaves only working-tree changes.
    assert_eq!(files(states[1]), [(false, true)]);
    // Discarding asks first.
    assert_eq!(states[2]["overlay"]["title"], "Discard hunk");

    let content = std::fs::read_to_string(repo.join("f.txt")).unwrap();
    assert!(content.contains("line three\n"), "first hunk kept");
    assert!(content.contains("line 27\n"), "second hunk discarded");
}

/// Poll `state` until `done` holds (or the timeout passes); returns the last state.
fn poll_state(
    send: &mut dyn FnMut(&str) -> Value,
    timeout: Duration,
    done: &dyn Fn(&Value) -> bool,
) -> Value {
    let start = Instant::now();
    loop {
        let state = send("state")["result"].clone();
        if done(&state) || start.elapsed() > timeout {
            return state;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn file_watcher_refreshes_on_outside_changes_only() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let repo = make_git_repo("watcher");
    std::fs::write(repo.join(".gitignore"), "build/\n").unwrap();
    let mut child = katana_cmd()
        .env("KATANA_SCRIPT_WATCH", "1")
        .arg("--control")
        .arg(repo.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana --control");
    let _kill = KillOnPanic(child.id());
    let mut stdin = child.stdin.take().expect("child stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("child stdout"));
    let mut send = |command: &str| -> Value {
        writeln!(stdin, "{command}").unwrap();
        stdin.flush().unwrap();
        read_line_value(&mut reader)
    };
    let tab = |state: &Value| state["tabs"][0].clone();
    let has_file = |state: &Value, name: &str| {
        state["tabs"][0]["files"]
            .as_array()
            .is_some_and(|files| files.iter().any(|f| f["path"] == name))
    };

    assert_eq!(send("wait")["ok"], true);
    let state = poll_state(&mut send, Duration::from_secs(10), &|s| {
        s["tabs"][0]["watching"] == true
    });
    assert_eq!(
        tab(&state)["watching"],
        true,
        "watcher should start: {state}"
    );

    // A new file shows up without a manual refresh.
    std::fs::write(repo.join("fresh.txt"), "hello\n").unwrap();
    let state = poll_state(&mut send, Duration::from_secs(10), &|s| {
        has_file(s, "fresh.txt")
    });
    assert!(
        has_file(&state, "fresh.txt"),
        "watcher missed a new file: {state}"
    );

    // Build output that git ignores does not trigger a refresh.
    std::thread::sleep(Duration::from_millis(1200));
    let before = send("state")["result"]["tabs"][0]["refresh_count"]
        .as_u64()
        .unwrap();
    std::fs::create_dir_all(repo.join("build/deep")).unwrap();
    std::fs::write(repo.join("build/deep/out.bin"), b"binary").unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    let after = send("state")["result"]["tabs"][0]["refresh_count"]
        .as_u64()
        .unwrap();
    assert_eq!(before, after, "ignored files must not refresh the view");

    // A commit made outside Katana appears.
    run_git(&repo, &["add", "fresh.txt"]);
    run_git(&repo, &["commit", "-qm", "Outside commit"]);
    let state = poll_state(&mut send, Duration::from_secs(10), &|s| {
        s["tabs"][0]["commits"][0]["summary"] == "Outside commit"
    });
    assert_eq!(
        tab(&state)["commits"][0]["summary"],
        "Outside commit",
        "watcher missed an outside commit"
    );

    let _ = send("quit");
    let _ = child.wait();
}

#[test]
fn file_watcher_follows_linked_worktrees_and_moved_directories() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let main = make_git_repo("watcher-main");
    let outside = temp_dir("watcher-outside");
    let worktree = outside.path().join("wt");
    run_git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "side",
            &worktree.display().to_string(),
        ],
    );
    let mut child = katana_cmd()
        .env("KATANA_SCRIPT_WATCH", "1")
        .arg("--control")
        .arg(&worktree)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana --control");
    let _kill = KillOnPanic(child.id());
    let mut stdin = child.stdin.take().expect("child stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("child stdout"));
    let mut send = |command: &str| -> Value {
        writeln!(stdin, "{command}").unwrap();
        stdin.flush().unwrap();
        read_line_value(&mut reader)
    };
    assert_eq!(send("wait")["ok"], true);
    poll_state(&mut send, Duration::from_secs(10), &|s| {
        s["tabs"][0]["watching"] == true
    });

    // A commit from a terminal in the linked worktree: its HEAD and index
    // live under the main repository's .git/worktrees.
    std::fs::write(worktree.join("side.txt"), "side\n").unwrap();
    run_git(&worktree, &["add", "side.txt"]);
    run_git(&worktree, &["commit", "-qm", "Worktree commit"]);
    let state = poll_state(&mut send, Duration::from_secs(10), &|s| {
        s["tabs"][0]["commits"][0]["summary"] == "Worktree commit"
    });
    assert_eq!(
        state["tabs"][0]["commits"][0]["summary"], "Worktree commit",
        "watcher missed a commit in a linked worktree"
    );

    // A directory moved into the tree gets watched: a later edit inside it
    // shows up.
    let staging = outside.path().join("incoming");
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::write(staging.join("a.txt"), "a\n").unwrap();
    std::fs::rename(&staging, worktree.join("incoming")).unwrap();
    poll_state(&mut send, Duration::from_secs(10), &|s| {
        s["tabs"][0]["files"]
            .as_array()
            .is_some_and(|f| f.iter().any(|f| f["path"] == "incoming/"))
            || s["tabs"][0]["files"]
                .as_array()
                .is_some_and(|f| f.iter().any(|f| f["path"] == "incoming/a.txt"))
    });
    std::thread::sleep(Duration::from_millis(800));
    let before = send("state")["result"]["tabs"][0]["refresh_count"]
        .as_u64()
        .unwrap();
    std::fs::write(worktree.join("incoming/b.txt"), "b\n").unwrap();
    let state = poll_state(&mut send, Duration::from_secs(10), &|s| {
        s["tabs"][0]["refresh_count"].as_u64().unwrap_or(0) > before
    });
    assert!(
        state["tabs"][0]["refresh_count"].as_u64().unwrap() > before,
        "watcher missed a change inside a moved-in directory"
    );
    let _ = send("quit");
    let _ = child.wait();
}

#[test]
fn file_watcher_does_not_loop_on_jj_operations() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let jj_ok = Command::new("jj")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !jj_ok {
        return;
    }
    let repo = temp_dir("watcher-jj");
    let status = Command::new("jj")
        .current_dir(repo.path())
        .args(["git", "init", "--colocate"])
        .env("JJ_CONFIG", empty_config_path())
        .output()
        .unwrap();
    assert!(status.status.success());
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();

    let mut child = katana_cmd()
        .env("KATANA_SCRIPT_WATCH", "1")
        .arg("--control")
        .arg(repo.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana --control");
    let _kill = KillOnPanic(child.id());
    let mut stdin = child.stdin.take().expect("child stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("child stdout"));
    let mut send = |command: &str| -> Value {
        writeln!(stdin, "{command}").unwrap();
        stdin.flush().unwrap();
        read_line_value(&mut reader)
    };
    assert_eq!(send("wait")["ok"], true);
    let state = poll_state(&mut send, Duration::from_secs(10), &|s| {
        s["tabs"][0]["watching"] == true
    });
    assert_eq!(state["tabs"][0]["watching"], true);
    // jj records an operation for Katana's own reads; that must not start
    // a refresh loop.
    std::thread::sleep(Duration::from_millis(500));
    let before = send("state")["result"]["tabs"][0]["refresh_count"]
        .as_u64()
        .unwrap();
    std::thread::sleep(Duration::from_secs(3));
    let after = send("state")["result"]["tabs"][0]["refresh_count"]
        .as_u64()
        .unwrap();
    assert!(after - before <= 1, "refresh loop: {before} -> {after}");
    let _ = send("quit");
    let _ = child.wait();
}

fn git_local_config(repo: &Path, key: &str) -> Option<String> {
    let out = git_cmd(repo, &["config", "--local", "--get", key])
        .output()
        .unwrap();
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[test]
fn scripted_ui_repository_settings_edit_git_config_and_test_remotes() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let repo = make_git_repo("settings-git");
    let bare = temp_dir("settings-git-bare");
    run_git(&bare, &["init", "-q", "--bare", "-b", "main"]);
    let bare_url = bare.path().display().to_string();
    run_git(&repo, &["remote", "add", "origin", &bare_url]);
    run_git(&repo, &["push", "-q", "origin", "main"]);
    let missing = repo.path().join("no-such-remote");
    run_git(
        &repo,
        &["remote", "add", "broken", &missing.display().to_string()],
    );

    let mut child = katana_cmd()
        .arg("--control")
        .arg(repo.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana --control");
    let _kill = KillOnPanic(child.id());
    let mut stdin = child.stdin.take().expect("child stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("child stdout"));
    let mut send = |command: &str| -> Value {
        writeln!(stdin, "{command}").unwrap();
        stdin.flush().unwrap();
        let response = read_line_value(&mut reader);
        assert_eq!(response["ok"], true, "{command}: {response}");
        response
    };
    send("wait");
    send("section settings");
    send("wait");
    let state = send("state")["result"].clone();
    let tab = &state["tabs"][0];
    assert_eq!(tab["section"], "settings");
    assert_eq!(tab["sidebar_selected"], "view:settings");
    let page = &tab["settings_page"];
    assert_eq!(page["loaded"], true, "{page}");
    assert_eq!(page["name"], "UI Test");
    assert_eq!(page["email"], "ui@test.local");
    assert_eq!(page["prune_on_fetch"], true);
    assert_eq!(page["rebase_on_pull"], false);
    assert_eq!(page["sign"], false);
    assert_eq!(page["dirty"], false);

    // Edit everything, then Reset puts the stored values back.
    send("settings-set name Someone Else");
    send("settings-toggle rebase");
    let page = send("state")["result"]["tabs"][0]["settings_page"].clone();
    assert_eq!(page["dirty"], true);
    send("settings-reset");
    let page = send("state")["result"]["tabs"][0]["settings_page"].clone();
    assert_eq!(page["name"], "UI Test");
    assert_eq!(page["rebase_on_pull"], false);
    assert_eq!(page["dirty"], false);

    // A bad email is refused before anything is written.
    send("settings-set email not-an-email");
    send("settings-save");
    send("wait");
    assert_eq!(
        git_local_config(&repo, "user.email").as_deref(),
        Some("ui@test.local")
    );

    send("settings-set name Katana Tester");
    send("settings-set email tester@example.com");
    send("settings-set key ~/.ssh/id_ed25519.pub");
    send("settings-toggle sign");
    send("settings-toggle prune");
    send("settings-toggle rebase");
    send("settings-toggle auto-fetch");
    send("settings-save");
    send("wait");
    let state = send("state")["result"].clone();
    let page = &state["tabs"][0]["settings_page"];
    assert_eq!(page["dirty"], false, "{page}");
    assert_eq!(page["name"], "Katana Tester");
    let config = |key| git_local_config(&repo, key);
    assert_eq!(config("user.name").as_deref(), Some("Katana Tester"));
    assert_eq!(config("user.email").as_deref(), Some("tester@example.com"));
    assert_eq!(
        config("user.signingkey").as_deref(),
        Some("~/.ssh/id_ed25519.pub")
    );
    assert_eq!(config("gpg.format").as_deref(), Some("ssh"));
    assert_eq!(config("commit.gpgsign").as_deref(), Some("true"));
    assert_eq!(config("fetch.prune").as_deref(), Some("false"));
    assert_eq!(config("pull.rebase").as_deref(), Some("true"));
    let settings_path = state["settings"]["path"].as_str().unwrap().to_string();
    let settings = std::fs::read_to_string(&settings_path).unwrap();
    assert!(
        settings.contains(&*repo.path().display().to_string()),
        "auto_fetch stored: {settings}"
    );

    // Clearing a field removes the repository's own value.
    send("settings-set name");
    send("settings-save");
    send("wait");
    assert_eq!(config("user.name"), None);

    // Connection tests.
    send("remote-test origin");
    send("remote-test broken");
    send("wait");
    let tests = send("state")["result"]["tabs"][0]["remote_tests"].clone();
    assert_eq!(tests["origin"]["state"], "connected", "{tests}");
    assert_eq!(tests["broken"]["state"], "failed", "{tests}");

    // Remove from Katana: asks, then closes the tab; nothing on disk goes.
    send("settings-remove");
    let state = send("state")["result"].clone();
    assert_eq!(state["overlay"]["title"], "Remove repository from Katana");
    send("dialog-confirm");
    let state = send("state")["result"].clone();
    assert_eq!(state["tabs"].as_array().unwrap().len(), 0);
    assert!(repo.path().join(".git").is_dir());
    send("quit");
    let _ = wait_with_timeout(child, Duration::from_secs(10));
}

#[test]
fn scripted_ui_repository_settings_edit_jj_repo_config() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let jj_ok = Command::new("jj")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !jj_ok {
        return;
    }
    // jj keeps per-repository config under the user config directory.
    let home = temp_dir("settings-jj-home");
    let repo = temp_dir("settings-jj");
    let jj = |args: &[&str]| {
        let out = Command::new("jj")
            .current_dir(repo.path())
            .args(args)
            .env("JJ_CONFIG", empty_config_path())
            .env("XDG_CONFIG_HOME", home.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "jj {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    jj(&["git", "init", "--colocate"]);

    let mut child = katana_cmd()
        .env("XDG_CONFIG_HOME", home.path())
        .arg("--control")
        .arg(repo.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana --control");
    let _kill = KillOnPanic(child.id());
    let mut stdin = child.stdin.take().expect("child stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("child stdout"));
    let mut send = |command: &str| -> Value {
        writeln!(stdin, "{command}").unwrap();
        stdin.flush().unwrap();
        let response = read_line_value(&mut reader);
        assert_eq!(response["ok"], true, "{command}: {response}");
        response
    };
    send("wait");
    send("section settings");
    send("wait");
    let page = send("state")["result"]["tabs"][0]["settings_page"].clone();
    assert_eq!(page["loaded"], true, "{page}");
    assert_eq!(page["name"], "");
    send("settings-set name Jay \"Jay\" Kay");
    send("settings-set email true@example.com");
    send("settings-toggle sign");
    send("settings-save");
    send("wait");
    let page = send("state")["result"]["tabs"][0]["settings_page"].clone();
    assert_eq!(page["dirty"], false, "{page}");
    assert_eq!(page["name"], "Jay \"Jay\" Kay");
    assert_eq!(page["sign"], true);
    send("quit");
    let _ = wait_with_timeout(child, Duration::from_secs(10));

    let stored = jj(&["config", "list", "--repo"]);
    assert!(
        stored.contains(r#"user.name = "Jay \"Jay\" Kay""#),
        "{stored}"
    );
    assert!(
        stored.contains("user.email = \"true@example.com\""),
        "{stored}"
    );
    assert!(stored.contains("signing.behavior = \"own\""), "{stored}");
    assert!(stored.contains("signing.backend = \"gpg\""), "{stored}");
}

/// A one-route HTTP server that demands Basic auth (like a Git host asking
/// for a token) and records the credentials it receives.
fn basic_auth_server() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{BufRead, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/repo.git", listener.local_addr().unwrap());
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let record = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
            let mut auth = None;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(value) = line.strip_prefix("Authorization: Basic ") {
                    auth = Some(value.trim().to_string());
                }
            }
            let mut stream = stream;
            let response = match auth {
                Some(token) => {
                    record.lock().unwrap().push(token);
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                }
                None => {
                    "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"katana\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                }
            };
            let _ = stream.write_all(response.as_bytes());
        }
    });
    (url, seen)
}

#[test]
fn scripted_ui_asks_for_https_credentials() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let (url, seen) = basic_auth_server();
    let repo = make_git_repo("askpass");
    run_git(&repo, &["remote", "add", "origin", &url]);

    let mut child = katana_cmd()
        // Short enough that typing a credential would exceed it.
        .env("KATANA_READ_TIMEOUT_SECS", "2")
        .arg("--control")
        .arg(repo.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana --control");
    let _kill = KillOnPanic(child.id());
    let mut stdin = child.stdin.take().expect("child stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("child stdout"));
    let mut send = |command: &str| -> Value {
        writeln!(stdin, "{command}").unwrap();
        stdin.flush().unwrap();
        let response = read_line_value(&mut reader);
        assert_eq!(response["ok"], true, "{command}: {response}");
        response
    };
    send("wait");
    send("fetch");
    let has_prompt = |s: &Value| s["credentials"].as_array().is_some_and(|c| !c.is_empty());
    let state = poll_state(&mut send, Duration::from_secs(15), &has_prompt);
    let prompt = &state["credentials"][0];
    assert!(
        prompt["prompt"]
            .as_str()
            .unwrap()
            .starts_with("Username for 'http://127.0.0.1:"),
        "{prompt}"
    );
    assert_eq!(prompt["masked"], false);
    // No credential helper (isolated config): offer to remember.
    assert_eq!(prompt["helper"], Value::Null);
    assert_eq!(prompt["remember"], true);
    send("dialog-submit alice");

    let state = poll_state(&mut send, Duration::from_secs(15), &|s| {
        s["credentials"][0]["prompt"]
            .as_str()
            .is_some_and(|p| p.starts_with("Password"))
    });
    let prompt = &state["credentials"][0];
    assert!(
        prompt["prompt"]
            .as_str()
            .unwrap()
            .starts_with("Password for 'http://alice@127.0.0.1:"),
        "{prompt}"
    );
    assert_eq!(prompt["masked"], true);
    send("dialog-submit ghp_example_token");
    send("wait");
    // base64("alice:ghp_example_token")
    assert_eq!(
        seen.lock().unwrap().first().map(String::as_str),
        Some("YWxpY2U6Z2hwX2V4YW1wbGVfdG9rZW4=")
    );

    // Remembered for the session: the next fetch does not ask again.
    send("fetch");
    send("wait");
    let state = send("state")["result"].clone();
    assert!(!has_prompt(&state), "{}", state["credentials"]);
    assert_eq!(seen.lock().unwrap().len(), 2);

    // Cancelling a prompt fails the operation instead of hanging.
    let repo2 = make_git_repo("askpass-cancel");
    let (url2, seen2) = basic_auth_server();
    run_git(&repo2, &["remote", "add", "origin", &url2]);
    send(&format!("open {}", repo2.path().display()));
    send("wait");
    send("fetch");
    poll_state(&mut send, Duration::from_secs(15), &has_prompt);
    send("dialog-cancel");
    send("wait");
    let state = send("state")["result"].clone();
    assert!(!has_prompt(&state));
    assert_eq!(state["tabs"][1]["busy"], false);
    assert!(seen2.lock().unwrap().is_empty());

    // The connection test (a read command, limited to 2 s here) waits for
    // the user instead of timing out under the open prompt.
    send("section settings");
    send("wait");
    send("remote-test origin");
    poll_state(&mut send, Duration::from_secs(15), &has_prompt);
    std::thread::sleep(Duration::from_secs(3));
    send("dialog-submit bob");
    poll_state(&mut send, Duration::from_secs(15), &has_prompt);
    std::thread::sleep(Duration::from_secs(1));
    send("dialog-submit pat");
    send("wait");
    // base64("bob:pat")
    assert!(
        seen2.lock().unwrap().iter().any(|t| t == "Ym9iOnBhdA=="),
        "{:?}",
        seen2.lock().unwrap()
    );
    send("quit");
    let _ = wait_with_timeout(child, Duration::from_secs(10));
}

#[test]
fn scripted_ui_add_remote_dialog_takes_a_bare_url() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let repo = make_git_repo("add-remote");
    let mut child = katana_cmd()
        .arg("--control")
        .arg(repo.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana --control");
    let _kill = KillOnPanic(child.id());
    let mut stdin = child.stdin.take().expect("child stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("child stdout"));
    let mut send = |command: &str| -> Value {
        writeln!(stdin, "{command}").unwrap();
        stdin.flush().unwrap();
        let response = read_line_value(&mut reader);
        assert_eq!(response["ok"], true, "{command}: {response}");
        response["result"].clone()
    };
    let url = "https://github.com/saliej/katana.git";
    send("wait");
    // As in the app: right-click the Remotes section, Add Remote...
    send("sidebar-menu section:remotes");
    send("menu-run Add Remote...");
    let overlay = send("state")["overlay"].clone();
    assert_eq!(overlay["type"], "add_remote", "{overlay}");
    assert_eq!(overlay["name"], "origin");
    // Only the URL: named origin.
    send(&format!("dialog-submit {url}"));
    send("wait");
    let state = send("state");
    assert_eq!(state["overlay"]["type"], "none");
    assert_eq!(state["tabs"][0]["remotes"][0]["name"], "origin");
    assert_eq!(state["tabs"][0]["remotes"][0]["fetch_url"], url);

    // The next suggestion avoids the taken name; a duplicate is refused in
    // the dialog, which stays open.
    send("sidebar-menu section:remotes");
    send("menu-run Add Remote...");
    assert_eq!(send("state")["overlay"]["name"], "upstream");
    send(&format!("dialog-submit origin {url}"));
    let overlay = send("state")["overlay"].clone();
    assert_eq!(overlay["type"], "add_remote");
    assert_eq!(overlay["error"], "A remote named `origin` already exists");
    send("dialog-cancel");
    send("quit");
    let _ = wait_with_timeout(child, Duration::from_secs(10));
}

#[test]
fn scripted_ui_push_asks_for_an_upstream_and_errors_only_toast() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let repo = make_git_repo("push-upstream");
    let bare = temp_dir("push-upstream-bare");
    run_git(&bare, &["init", "-q", "--bare", "-b", "main"]);
    run_git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            &bare.path().display().to_string(),
        ],
    );

    let mut child = katana_cmd()
        .arg("--control")
        .arg(repo.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana --control");
    let _kill = KillOnPanic(child.id());
    let mut stdin = child.stdin.take().expect("child stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("child stdout"));
    let mut send = |command: &str| -> Value {
        writeln!(stdin, "{command}").unwrap();
        stdin.flush().unwrap();
        let response = read_line_value(&mut reader);
        assert_eq!(response["ok"], true, "{command}: {response}");
        response["result"].clone()
    };
    send("wait");
    send("push");
    let overlay = send("state")["overlay"].clone();
    assert_eq!(overlay["title"], "Push branch", "{overlay}");
    assert_eq!(overlay["value"], "origin/main", "{overlay}");
    // A target without a known remote keeps the dialog open.
    send("dialog-submit nowhere/main");
    assert_eq!(send("state")["overlay"]["title"], "Push branch");
    send("dialog-submit origin/published");
    send("wait");
    let state = send("state");
    assert_eq!(
        state["tabs"][0]["upstream"], "origin/published",
        "{}",
        state["tabs"][0]
    );
    let out = git_cmd(&bare, &["rev-parse", "--verify", "refs/heads/published"])
        .output()
        .unwrap();
    assert!(out.status.success(), "branch pushed to the remote");

    // A failed operation is reported by a toast only, not left in the
    // status bar.
    run_git(
        &repo,
        &["remote", "set-url", "origin", "/nonexistent/repo.git"],
    );
    send("fetch");
    send("wait");
    let state = send("state");
    assert_eq!(
        state["tabs"][0]["error"],
        Value::Null,
        "{}",
        state["tabs"][0]["error"]
    );
    assert!(
        state["toasts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["error"] == true),
        "{}",
        state["toasts"]
    );
    send("quit");
    let _ = wait_with_timeout(child, Duration::from_secs(10));
}

#[test]
fn scripted_ui_git_pull_dialog_chooses_branch_rebase_and_stash() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    // notes.txt has an uncommitted change: a rebasing pull needs a stash.
    let repo = make_git_repo("git-pull-dialog");
    let bare = temp_dir("git-pull-dialog-remote");
    run_git(&bare, &["init", "-q", "--bare", "-b", "main"]);
    let url = bare.path().display().to_string();
    run_git(&repo, &["remote", "add", "origin", &url]);
    run_git(&repo, &["push", "-q", "-u", "origin", "main"]);
    let other = temp_dir("git-pull-dialog-other");
    run_git(other.path(), &["clone", "-q", &url, "o"]);
    let other_repo = other.path().join("o");
    let commit = |message: &str| {
        run_git(
            &other_repo,
            &[
                "-c",
                "user.name=O",
                "-c",
                "user.email=o@x",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                message,
            ],
        );
    };
    commit("Upstream work");
    run_git(&other_repo, &["push", "-q", "origin", "main"]);
    run_git(&other_repo, &["switch", "-q", "-c", "topic"]);
    commit("Topic work");
    run_git(&other_repo, &["push", "-q", "origin", "topic"]);
    let rev = |dir: &Path, rev: &str| {
        let out = git_cmd(dir, &["rev-parse", rev]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };

    let mut child = katana_cmd()
        .arg("--control")
        .arg(repo.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana --control");
    let _kill = KillOnPanic(child.id());
    let mut stdin = child.stdin.take().expect("child stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("child stdout"));
    // `must`: assert success and return the result; else the response.
    let mut call = |command: &str, must: bool| -> Value {
        writeln!(stdin, "{command}").unwrap();
        stdin.flush().unwrap();
        let response = read_line_value(&mut reader);
        if !must {
            return response;
        }
        assert_eq!(response["ok"], true, "{command}: {response}");
        response["result"].clone()
    };
    call("wait", true);
    call("fetch", true);
    call("wait", true);
    let before = rev(repo.path(), "HEAD");
    let open_dialog = |call: &mut dyn FnMut(&str, bool) -> Value| {
        call("pull-dialog", true);
        // Opens after reading pull.rebase.
        let started = Instant::now();
        loop {
            let overlay = call("state", true)["overlay"].clone();
            if overlay["type"] != "none" || started.elapsed() > Duration::from_secs(5) {
                break overlay;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let overlay = open_dialog(&mut call);
    assert_eq!(overlay["type"], "pull", "{overlay}");
    assert_eq!(overlay["into"], "main");
    assert_eq!(overlay["remote"], "origin");
    // The upstream is chosen first.
    assert_eq!(overlay["branch"], "origin/main");
    assert_eq!(overlay["rebase"], false);
    assert_eq!(overlay["autostash"], false);
    assert!(
        overlay["branches"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b == "origin/topic"),
        "{overlay}"
    );
    assert_eq!(call("pull-remote nope", false)["ok"], false);
    assert_eq!(call("pull-branch origin/nope", false)["ok"], false);

    // Without stashing, git refuses to rebase over local changes.
    call("pull-option rebase", true);
    call("dialog-submit", true);
    call("wait", true);
    assert_eq!(rev(repo.path(), "HEAD"), before);
    let state = call("state", true);
    assert!(
        state["toasts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["error"] == true),
        "{}",
        state["toasts"]
    );

    // Pull another branch, rebasing, with the change stashed around it.
    let overlay = open_dialog(&mut call);
    assert_eq!(overlay["type"], "pull", "{overlay}");
    call("pull-branch origin/topic", true);
    call("pull-option rebase", true);
    call("pull-option stash", true);
    let overlay = call("state", true)["overlay"].clone();
    assert_eq!(overlay["branch"], "origin/topic");
    assert_eq!(overlay["rebase"], true);
    assert_eq!(overlay["autostash"], true);
    call("dialog-submit", true);
    call("wait", true);
    assert_eq!(
        rev(repo.path(), "HEAD"),
        rev(&other_repo, "topic"),
        "{}",
        call("state", true)["toasts"]
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("notes.txt")).unwrap(),
        "line one\nline two\nline three\n"
    );
    call("quit", true);
    let _ = wait_with_timeout(child, Duration::from_secs(10));
}

#[test]
fn scripted_ui_git_push_options_force_and_tags() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let repo = make_git_repo("git-push-options");
    let bare = temp_dir("git-push-options-remote");
    run_git(&bare, &["init", "-q", "--bare", "-b", "main"]);
    run_git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            &bare.path().display().to_string(),
        ],
    );
    run_git(&repo, &["push", "-q", "-u", "origin", "main"]);

    let mut child = katana_cmd()
        .arg("--control")
        .arg(repo.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana --control");
    let mut stdin = child.stdin.take().expect("child stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("child stdout"));
    let mut send = |command: &str| -> Value {
        writeln!(stdin, "{command}").unwrap();
        stdin.flush().unwrap();
        let response = read_line_value(&mut reader);
        assert_eq!(response["ok"], true, "{command}: {response}");
        response["result"].clone()
    };
    let remote_head = |branch: &str| {
        let out = git_cmd(&bare, &["rev-parse", "--verify", "-q", branch])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    let local_head = || {
        let out = git_cmd(&repo, &["rev-parse", "HEAD"]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    send("wait");
    // Push... to a differently named branch, without changing the upstream.
    send("push-dialog");
    // Opens after capturing the target's remote-tracking commit.
    let started = Instant::now();
    let overlay = loop {
        let overlay = send("state")["overlay"].clone();
        if overlay["type"] != "none" || started.elapsed() > Duration::from_secs(5) {
            break overlay;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(overlay["type"], "push", "{overlay}");
    assert_eq!(overlay["target"], "origin/main");
    assert_eq!(overlay["set_upstream"], false);
    send("dialog-submit origin/review");
    send("wait");
    assert_eq!(remote_head("review"), local_head());
    assert_eq!(send("state")["tabs"][0]["upstream"], "origin/main");

    let wait_overlay = |send: &mut dyn FnMut(&str) -> Value| {
        let started = Instant::now();
        loop {
            let overlay = send("state")["overlay"].clone();
            if overlay["type"] != "none" || started.elapsed() > Duration::from_secs(5) {
                break overlay;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    // A rewritten branch is rejected; Katana offers a lease-protected force.
    run_git(&repo, &["commit", "-q", "--amend", "-m", "Rewritten"]);
    send("refresh");
    send("wait");
    send("push");
    send("wait");
    let overlay = wait_overlay(&mut send);
    assert_eq!(
        overlay["title"],
        "Force push?",
        "{overlay} {}",
        send("state")["toasts"]
    );
    assert!(
        overlay["message"].to_string().contains("origin/main"),
        "{overlay}"
    );
    send("dialog-confirm");
    send("wait");
    assert_eq!(
        remote_head("main"),
        local_head(),
        "{}",
        send("state")["toasts"]
    );

    // Someone else pushed (not fetched here): rejected, but no force is
    // offered (it would throw their work away).
    let other = temp_dir("git-push-options-other");
    run_git(
        other.path(),
        &["clone", "-q", &bare.path().display().to_string(), "o"],
    );
    let other_repo = other.path().join("o");
    run_git(
        &other_repo,
        &[
            "-c",
            "user.name=O",
            "-c",
            "user.email=o@x",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "Theirs",
        ],
    );
    run_git(&other_repo, &["push", "-q", "origin", "main"]);
    run_git(&repo, &["commit", "-q", "--allow-empty", "-m", "Mine"]);
    send("refresh");
    send("wait");
    send("push");
    send("wait");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        send("state")["overlay"]["type"],
        "none",
        "no force offer for unfetched work"
    );

    // Triangular: pushes go to a fork (pushRemote); the offer targets the
    // fork, not the upstream.
    let fork = temp_dir("git-push-options-fork");
    run_git(&fork, &["init", "-q", "--bare", "-b", "main"]);
    run_git(
        &repo,
        &["remote", "add", "fork", &fork.path().display().to_string()],
    );
    run_git(&repo, &["push", "-q", "fork", "main"]);
    run_git(&repo, &["config", "branch.main.pushRemote", "fork"]);
    run_git(
        &repo,
        &[
            "commit",
            "-q",
            "--amend",
            "--allow-empty",
            "-m",
            "Rewritten again",
        ],
    );
    send("refresh");
    send("wait");
    send("push");
    send("wait");
    let overlay = wait_overlay(&mut send);
    assert!(
        overlay["message"].to_string().contains("fork/main"),
        "{overlay}"
    );
    send("dialog-confirm");
    send("wait");
    let fork_head = git_cmd(&fork, &["rev-parse", "main"]).output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&fork_head.stdout).trim(),
        local_head()
    );
    run_git(&repo, &["config", "--unset", "branch.main.pushRemote"]);

    // Tags: one, then all.
    run_git(&repo, &["tag", "v1"]);
    run_git(&repo, &["tag", "v2"]);
    send("refresh");
    send("wait");
    send("sidebar-click section:tags");
    send("sidebar-menu tag:v1");
    send("menu-run Push Tag 'v1'");
    send("wait");
    assert!(!remote_head("refs/tags/v1").is_empty());
    assert!(remote_head("refs/tags/v2").is_empty(), "only the one tag");
    send("sidebar-menu section:tags");
    send("menu-run Push All Tags");
    send("wait");
    assert!(!remote_head("refs/tags/v2").is_empty());
    send("quit");
    let _ = wait_with_timeout(child, Duration::from_secs(10));
}

#[test]
fn scripted_ui_git_renames_branches_sets_upstreams_and_deletes_remote_branches() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let repo = make_git_repo("git-branches");
    let bare = temp_dir("git-branches-remote");
    run_git(&bare, &["init", "-q", "--bare", "-b", "main"]);
    run_git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            &bare.path().display().to_string(),
        ],
    );
    run_git(&repo, &["push", "-q", "-u", "origin", "main"]);
    run_git(&repo, &["branch", "feature"]);
    run_git(&repo, &["push", "-q", "origin", "feature:old-remote"]);
    run_git(&repo, &["fetch", "-q"]);

    let mut child = katana_cmd()
        .arg("--control")
        .arg(repo.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana --control");
    let mut stdin = child.stdin.take().expect("child stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("child stdout"));
    let mut send = |command: &str| -> Value {
        writeln!(stdin, "{command}").unwrap();
        stdin.flush().unwrap();
        let response = read_line_value(&mut reader);
        assert_eq!(response["ok"], true, "{command}: {response}");
        response["result"].clone()
    };
    send("wait");
    assert_eq!(send("state")["tabs"][0]["upstreams"]["main"], "origin/main");

    // Rename; a name in use keeps the dialog.
    send("sidebar-menu branch:feature");
    send("menu-run Rename...");
    send("dialog-submit main");
    assert_eq!(send("state")["overlay"]["title"], "Rename 'feature'");
    // A name that reads as a remote branch would make refs ambiguous.
    send("dialog-submit origin/main");
    assert_eq!(send("state")["overlay"]["title"], "Rename 'feature'");
    send("dialog-submit topic");
    send("wait");
    let branches = send("state")["tabs"][0]["branches"].to_string();
    assert!(
        branches.contains("\"topic\"") && !branches.contains("\"feature\""),
        "{branches}"
    );

    // Set Upstream: a missing remote branch keeps the dialog; an existing
    // one is tracked.
    send("sidebar-menu branch:topic");
    send("menu-run Set Upstream...");
    assert_eq!(send("state")["overlay"]["value"], "origin/topic");
    send("dialog-submit origin/topic");
    assert_eq!(send("state")["overlay"]["title"], "Upstream of 'topic'");
    send("dialog-submit origin/old-remote");
    send("wait");
    assert_eq!(
        send("state")["tabs"][0]["upstreams"]["topic"],
        "origin/old-remote"
    );
    // The menu now offers changing and unsetting it.
    let menu = send("sidebar-menu branch:topic").to_string();
    assert!(
        menu.contains("Change Upstream (now 'origin/old-remote')"),
        "{menu}"
    );
    send("menu-run Unset Upstream");
    send("wait");
    assert_eq!(send("state")["tabs"][0]["upstreams"]["topic"], Value::Null);

    // Delete from Remote.
    send("sidebar-click remote:origin");
    send("sidebar-menu rbranch:origin:old-remote");
    send("menu-run Delete from Remote...");
    assert_eq!(send("state")["overlay"]["title"], "Delete remote branch");
    send("dialog-confirm");
    send("wait");
    let out = git_cmd(
        &bare,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
    )
    .output()
    .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "main");

    // Already deleted on the remote (by someone else): the stale local
    // copy is pruned instead of an error.
    run_git(&repo, &["push", "-q", "origin", "main:doomed"]);
    run_git(&repo, &["fetch", "-q"]);
    run_git(&bare, &["branch", "-D", "doomed"]);
    send("refresh");
    send("wait");
    send("sidebar-menu rbranch:origin:doomed");
    send("menu-run Delete from Remote...");
    send("dialog-confirm");
    send("wait");
    let state = send("state");
    assert!(
        state["toasts"].to_string().contains("already gone"),
        "{}",
        state["toasts"]
    );
    assert!(
        !state["tabs"][0]["branches"]
            .to_string()
            .contains("origin/doomed")
    );
    send("quit");
    let _ = wait_with_timeout(child, Duration::from_secs(10));
}

fn jj_available() -> bool {
    Command::new("jj")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Run jj in `dir` with an isolated config and a fixed identity.
fn run_jj(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("jj")
        .current_dir(dir)
        .args(args)
        .env("JJ_CONFIG", empty_config_path())
        .env("JJ_USER", "UI Test")
        .env("JJ_EMAIL", "ui@test.local")
        .output()
        .expect("run jj");
    assert!(
        out.status.success(),
        "jj {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn file_status(tab: &Value, path: &str) -> Option<String> {
    tab["files"]
        .as_array()?
        .iter()
        .find(|f| f["path"] == path)
        .and_then(|f| f["status"].as_str().map(str::to_string))
}

#[test]
fn scripted_ui_resolves_git_conflicts() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    // file.txt: one conflict; two.txt: two conflicts, with a diff3 base.
    let repo = temp_dir("resolve-git");
    run_git(&repo, &["init", "-q", "-b", "main"]);
    run_git(&repo, &["config", "user.email", "ui@test.local"]);
    run_git(&repo, &["config", "user.name", "UI Test"]);
    run_git(&repo, &["config", "merge.conflictStyle", "diff3"]);
    let two = |b: &str, f: &str| format!("a\n{b}\nc\nd\ne\nx\ny\nz\nw\n{f}\ng\n");
    std::fs::write(repo.join("file.txt"), "base\n").unwrap();
    std::fs::write(repo.join("two.txt"), two("b", "f")).unwrap();
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-qm", "Base"]);
    run_git(&repo, &["switch", "-qc", "feature"]);
    std::fs::write(repo.join("file.txt"), "feature\n").unwrap();
    std::fs::write(repo.join("two.txt"), two("B-feature", "F-feature")).unwrap();
    run_git(&repo, &["commit", "-qam", "Feature"]);
    run_git(&repo, &["switch", "-q", "main"]);
    std::fs::write(repo.join("file.txt"), "main\n").unwrap();
    std::fs::write(repo.join("two.txt"), two("B-main", "F-main")).unwrap();
    run_git(&repo, &["commit", "-qam", "Main"]);
    let merge = git_cmd(&repo, &["merge", "feature"]).output().unwrap();
    assert!(!merge.status.success(), "the merge should conflict");

    let responses = run_ui_script(
        "resolve-git",
        &format!(
            concat!(
                "open {repo}\n",
                "wait\n",
                "section changes\n",
                "select-file two.txt\n",
                "wait\n",
                "state\n",
                // Saving with a conflict open is refused.
                "conflict-choose 0 theirs\n",
                "conflict-save\n",
                "state\n",
                "conflict-choose 1 edit F-both\n",
                "conflict-save\n",
                "wait\n",
                "state\n",
                // The other file, whole with one side.
                "select-file file.txt\n",
                "wait\n",
                "state\n",
                "conflict-take ours\n",
                "wait\n",
                "state\n",
                "quit\n",
            ),
            repo = repo.display()
        ),
    );
    assert!(
        responses.iter().all(|r| r["ok"] == true),
        "every command should succeed: {responses:?}"
    );
    let tabs = tab_states(&responses);
    let conflict = &tabs[0]["conflict"];
    assert_eq!(conflict["path"], "two.txt", "{conflict}");
    assert_eq!(conflict["open"], 2);
    let hunks = conflict["hunks"].as_array().unwrap();
    assert_eq!(hunks.len(), 2);
    assert_eq!(hunks[0]["sides"][0], "HEAD");
    assert_eq!(hunks[0]["sides"][1], "feature");
    assert_eq!(hunks[0]["base"], true);
    assert!(
        tabs[1]["conflict"]["error"]
            .as_str()
            .is_some_and(|e| e.contains("1 conflict still")),
        "{}",
        tabs[1]["conflict"]
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("two.txt")).unwrap(),
        "a\nB-feature\nc\nd\ne\nx\ny\nz\nw\nF-both\ng\n"
    );
    assert_ne!(file_status(&tabs[2], "two.txt").as_deref(), Some("!"));
    assert_eq!(tabs[3]["conflict"]["path"], "file.txt");
    assert_eq!(
        std::fs::read_to_string(repo.join("file.txt")).unwrap(),
        "main\n"
    );
    assert_eq!(
        tabs[4]["files"]
            .as_array()
            .map(|f| f.iter().any(|f| f["status"] == "!")),
        Some(false)
    );
    // Both are resolved in the index.
    let unmerged = git_cmd(&repo, &["ls-files", "-u"]).output().unwrap();
    assert!(
        unmerged.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&unmerged.stdout)
    );
}

#[test]
fn scripted_ui_resolves_jj_conflicts() {
    if !display_available() || !jj_available() {
        eprintln!("skipping UI script test: no display server or jj");
        return;
    }
    let repo = temp_dir("resolve-jj");
    run_jj(&repo, &["git", "init", "--colocate"]);
    std::fs::write(repo.join("f.txt"), "a\nb\nc\n").unwrap();
    std::fs::write(repo.join("g.txt"), "base\n").unwrap();
    run_jj(&repo, &["commit", "-m", "base"]);
    run_jj(&repo, &["bookmark", "create", "base", "-r", "@-"]);
    std::fs::write(repo.join("f.txt"), "a\nB1\nc\n").unwrap();
    std::fs::write(repo.join("g.txt"), "one\n").unwrap();
    run_jj(&repo, &["commit", "-m", "side1"]);
    run_jj(&repo, &["new", "base"]);
    std::fs::write(repo.join("f.txt"), "a\nB2\nc\n").unwrap();
    std::fs::write(repo.join("g.txt"), "two\n").unwrap();
    run_jj(&repo, &["commit", "-m", "side2"]);
    run_jj(
        &repo,
        &[
            "new",
            "description(substring:side1)",
            "description(substring:side2)",
        ],
    );

    let responses = run_ui_script(
        "resolve-jj",
        &format!(
            concat!(
                "open {repo}\n",
                "wait\n",
                "section changes\n",
                "select-file f.txt\n",
                "wait\n",
                "state\n",
                "conflict-choose 0 both\n",
                "conflict-save\n",
                "wait\n",
                "state\n",
                "select-file g.txt\n",
                "wait\n",
                "conflict-take theirs\n",
                "wait\n",
                "state\n",
                "quit\n",
            ),
            repo = repo.display()
        ),
    );
    assert!(
        responses.iter().all(|r| r["ok"] == true),
        "every command should succeed: {responses:?}"
    );
    let tabs = tab_states(&responses);
    // Both files are listed as conflicted, though unchanged from the
    // merged parents.
    assert_eq!(
        file_status(&tabs[0], "f.txt").as_deref(),
        Some("!"),
        "{}",
        tabs[0]["files"]
    );
    assert_eq!(file_status(&tabs[0], "g.txt").as_deref(), Some("!"));
    let hunks = tabs[0]["conflict"]["hunks"].as_array().unwrap();
    assert_eq!(hunks.len(), 1);
    assert_eq!(hunks[0]["base"], true);
    assert_eq!(
        std::fs::read_to_string(repo.join("f.txt")).unwrap(),
        "a\nB1\nB2\nc\n"
    );
    assert_ne!(file_status(&tabs[1], "f.txt").as_deref(), Some("!"));
    assert_eq!(
        std::fs::read_to_string(repo.join("g.txt")).unwrap(),
        "two\n"
    );
    assert_ne!(file_status(&tabs[2], "g.txt").as_deref(), Some("!"));
}

#[test]
fn scripted_ui_resolves_a_git_delete_conflict_with_one_side() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let repo = temp_dir("resolve-git-delete");
    run_git(&repo, &["init", "-q", "-b", "main"]);
    run_git(&repo, &["config", "user.email", "ui@test.local"]);
    run_git(&repo, &["config", "user.name", "UI Test"]);
    std::fs::write(repo.join("gone.txt"), "base\n").unwrap();
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-qm", "Base"]);
    run_git(&repo, &["switch", "-qc", "feature"]);
    run_git(&repo, &["rm", "-q", "gone.txt"]);
    run_git(&repo, &["commit", "-qm", "Delete"]);
    run_git(&repo, &["switch", "-q", "main"]);
    std::fs::write(repo.join("gone.txt"), "edited\n").unwrap();
    run_git(&repo, &["commit", "-qam", "Edit"]);
    assert!(
        !git_cmd(&repo, &["merge", "feature"])
            .output()
            .unwrap()
            .status
            .success()
    );

    let responses = run_ui_script(
        "resolve-git-delete",
        &format!(
            concat!(
                "open {repo}\n",
                "wait\n",
                "section changes\n",
                "select-file gone.txt\n",
                "wait\n",
                "state\n",
                "conflict-take theirs\n",
                "wait\n",
                "state\n",
                "quit\n",
            ),
            repo = repo.display()
        ),
    );
    assert!(
        responses.iter().all(|r| r["ok"] == true),
        "every command should succeed: {responses:?}"
    );
    let tabs = tab_states(&responses);
    assert_eq!(
        tabs[0]["conflict"]["markers"], false,
        "{}",
        tabs[0]["conflict"]
    );
    // Theirs deleted it.
    assert!(!repo.join("gone.txt").exists());
    let unmerged = git_cmd(&repo, &["ls-files", "-u"]).output().unwrap();
    assert!(unmerged.stdout.is_empty());
}

/// Runs a script of history searches against `repo` and returns the states.
fn run_search_script(repo: &Path, tag: &str, searches: &[&str]) -> Vec<Value> {
    let config = temp_dir(&format!("{tag}-config"));
    let scripts = temp_dir(&format!("{tag}-scripts"));
    let script_path = scripts.path().join("search.script");
    let mut script = format!("open {}\nwait\n", repo.display());
    for search in searches {
        script.push_str(&format!("search {search}\nwait\nstate\n"));
    }
    // The first search's newest result shows its details, and stays
    // selected through a refresh.
    script.push_str(&format!(
        "search {}\nwait\nselect-commit 0\nwait\nstate\nrefresh\nwait\nstate\nsearch-clear\nstate\nquit\n",
        searches[0]
    ));
    std::fs::write(&script_path, script).unwrap();
    let child = katana_cmd()
        .env("KATANA_CONFIG_DIR", config.path())
        .arg("--script")
        .arg(&script_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana");
    let output = wait_with_timeout(child, Duration::from_secs(60));
    assert!(
        output.status.success(),
        "katana failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let responses = parse_lines(&String::from_utf8_lossy(&output.stdout));
    assert!(
        responses.iter().all(|r| r["ok"] == true),
        "every command should succeed: {responses:?}"
    );
    responses
        .iter()
        .filter_map(|r| r.get("result"))
        .filter(|r| r.get("tabs").is_some())
        .map(|r| r["tabs"][0].clone())
        .collect()
}

fn search_ids(tab: &Value) -> Vec<String> {
    tab["search"]["ids"]
        .as_array()
        .unwrap_or_else(|| panic!("no search results: {tab}"))
        .iter()
        .map(|id| id.as_str().unwrap().to_string())
        .collect()
}

#[test]
fn scripted_ui_searches_git_history() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    // An old commit buried under more commits than the history list loads.
    let repo = temp_dir("search-git");
    run_git(&repo, &["init", "-q", "-b", "main"]);
    let mut stream = String::new();
    let commit =
        |stream: &mut String, n: usize, author: &str, msg: &str, file: &str, body: &str| {
            let parent = if n > 1 {
                format!("from :{}\n", n - 1)
            } else {
                String::new()
            };
            stream.push_str(&format!(
                "commit refs/heads/main\nmark :{n}\nauthor {author} <a@test.local> {t} +0000\n\
             committer {author} <a@test.local> {t} +0000\ndata {len}\n{msg}\n{parent}\
             M 644 inline {file}\ndata {blen}\n{body}\n",
                t = 1_600_000_000 + n * 60,
                len = msg.len(),
                blen = body.len(),
            ));
        };
    commit(
        &mut stream,
        1,
        "Ancient Author",
        "Bury the needle",
        "deep/needle.txt",
        "magic_token\n",
    );
    for n in 2..=650 {
        commit(
            &mut stream,
            n,
            "UI Test",
            &format!("Filler {n}"),
            "filler.txt",
            &format!("{n}\n"),
        );
    }
    let mut child = git_cmd(&repo, &["fast-import", "--quiet"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write as _;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stream.as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success());
    run_git(&repo, &["checkout", "-q", "main"]);
    let needle = String::from_utf8_lossy(
        &git_cmd(&repo, &["rev-list", "--max-parents=0", "HEAD"])
            .output()
            .unwrap()
            .stdout,
    )
    .trim()
    .to_string();

    let tabs = run_search_script(
        &repo,
        "search-git",
        &[
            "NEEDLE",
            "author:ancient",
            "path:deep/needle.txt",
            "content:magic_token",
            "author:\"UI Test\" path:deep",
            "\"Filler 64\"",
            "needle bury",
        ],
    );
    for (i, tab) in tabs[..4].iter().enumerate() {
        assert_eq!(search_ids(tab), vec![needle.clone()], "search {i}: {tab}");
    }
    assert!(search_ids(&tabs[4]).is_empty(), "terms combine");
    // The phrase `Filler 64` also matches 640 to 649.
    assert_eq!(search_ids(&tabs[5]).len(), 11);
    // Words match in any order.
    assert_eq!(search_ids(&tabs[6]), vec![needle.clone()]);
    // Selecting a result beyond the loaded history shows it.
    assert_eq!(tabs[7]["selected_commit"], needle.as_str());
    assert_eq!(tabs[7]["detail_message"], "Bury the needle");
    assert_eq!(
        tabs[8]["selected_commit"],
        needle.as_str(),
        "kept on refresh"
    );
    assert!(tabs[9]["search"].is_null());
    assert_ne!(tabs[9]["selected_commit"], needle.as_str());
}

#[test]
fn scripted_ui_searches_jj_history() {
    if !display_available() || !jj_available() {
        eprintln!("skipping UI script test: no display server or jj");
        return;
    }
    let repo = temp_dir("search-jj");
    run_jj(&repo, &["git", "init", "--colocate"]);
    std::fs::create_dir(repo.join("deep")).unwrap();
    std::fs::write(repo.join("deep/needle.txt"), "magic_token\n").unwrap();
    run_jj(&repo, &["commit", "-m", "Bury the needle"]);
    run_jj(
        &repo,
        &[
            "metaedit",
            "-r",
            "@-",
            "--author",
            "Ancient Author <a@test.local>",
        ],
    );
    std::fs::write(repo.join("other.txt"), "plain\n").unwrap();
    run_jj(&repo, &["commit", "-m", "Unrelated work"]);
    let needle = String::from_utf8_lossy(
        &Command::new("jj")
            .current_dir(&repo)
            .env("JJ_CONFIG", empty_config_path())
            .args([
                "log",
                "--no-graph",
                "-r",
                "description(substring:\"needle\")",
                "-T",
                "commit_id",
            ])
            .output()
            .unwrap()
            .stdout,
    )
    .trim()
    .to_string();

    let tabs = run_search_script(
        &repo,
        "search-jj",
        &[
            "NEEDLE",
            "author:ancient",
            "path:deep/needle.txt",
            "content:magic_token",
            "author:\"UI Test\" path:deep",
        ],
    );
    let found = |tab: &Value| -> Vec<String> { search_ids(tab) };
    for (i, tab) in tabs[..4].iter().enumerate() {
        assert_eq!(found(tab), vec![needle.clone()], "search {i}: {tab}");
    }
    assert!(found(&tabs[4]).is_empty(), "terms combine");
    assert_eq!(tabs[5]["detail_message"], "Bury the needle");
    assert_eq!(
        tabs[6]["selected_commit"],
        needle.as_str(),
        "kept on refresh"
    );
    assert!(tabs[7]["search"].is_null());
}

/// Runs a UI script and returns every response.
fn run_ui_script(tag: &str, script: &str) -> Vec<Value> {
    let config = temp_dir(&format!("{tag}-config"));
    let scripts = temp_dir(&format!("{tag}-scripts"));
    let script_path = scripts.path().join("ui.script");
    std::fs::write(&script_path, script).unwrap();
    let child = katana_cmd()
        .env("KATANA_CONFIG_DIR", config.path())
        .arg("--script")
        .arg(&script_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana");
    let output = wait_with_timeout(child, Duration::from_secs(60));
    assert!(
        output.status.success(),
        "katana failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    parse_lines(&String::from_utf8_lossy(&output.stdout))
}

fn git_out(repo: &Path, args: &[&str]) -> String {
    String::from_utf8_lossy(&git_cmd(repo, args).output().unwrap().stdout)
        .trim()
        .to_string()
}

#[test]
fn scripted_ui_interactive_rebase_rewrites_history() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let repo = temp_dir("rebase-i");
    run_git(&repo, &["init", "-q", "-b", "main"]);
    run_git(&repo, &["config", "user.email", "ui@test.local"]);
    run_git(&repo, &["config", "user.name", "UI Test"]);
    for n in 1..=5 {
        std::fs::write(repo.join(format!("f{n}.txt")), format!("{n}\n")).unwrap();
        run_git(&repo, &["add", "."]);
        run_git(&repo, &["commit", "-qm", &format!("C{n}")]);
    }
    let c2 = git_out(&repo, &["rev-parse", "HEAD~3"]);

    let responses = run_ui_script(
        "rebase-i",
        &format!(
            concat!(
                "open {repo}\n",
                "wait\n",
                // Rows newest first: C5, C4, C3, C2.
                "rebase-i {c2}\n",
                "wait\n",
                "state\n",
                // Unchanged, it refuses to run.
                "dialog-submit\n",
                "state\n",
                "rebase-action 3 reword\n",
                "rebase-message 3 Second\\n\\nWith a body\n",
                "rebase-action 1 fixup\n",
                "rebase-action 0 drop\n",
                "state\n",
                "dialog-submit\n",
                "wait\n",
                "state\n",
                // Reorder the two newest commits from the menu's Reword.
                "context-menu 0\n",
                "menu-run Reword...\n",
                "wait\n",
                "state\n",
                "dialog-cancel\n",
                "rebase-i HEAD~1\n",
                "wait\n",
                "rebase-move 0 down\n",
                "dialog-submit\n",
                "wait\n",
                "state\n",
                // Squashing the oldest commit has nothing to meld into.
                "rebase-i HEAD~2\n",
                "wait\n",
                "rebase-action 2 squash\n",
                "dialog-submit\n",
                "state\n",
                "quit\n",
            ),
            repo = repo.display(),
            c2 = c2,
        ),
    );
    assert!(
        responses.iter().all(|r| r["ok"] == true),
        "every command should succeed: {responses:?}"
    );
    let states: Vec<&Value> = responses
        .iter()
        .filter_map(|r| r.get("result"))
        .filter(|r| r.get("tabs").is_some())
        .collect();

    let opened = &states[0]["overlay"];
    assert_eq!(opened["type"], "interactive_rebase", "{opened}");
    let summaries: Vec<&str> = opened["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["summary"].as_str().unwrap())
        .collect();
    assert_eq!(summaries, ["C5", "C4", "C3", "C2"]);
    assert!(
        states[1]["overlay"]["error"]
            .as_str()
            .is_some_and(|e| e.contains("Nothing to change")),
        "{}",
        states[1]["overlay"]
    );
    let actions: Vec<&str> = states[2]["overlay"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["action"].as_str().unwrap())
        .collect();
    assert_eq!(actions, ["drop", "fixup", "pick", "reword"]);

    // C5 dropped, C4 melded into C3, C2 reworded.
    assert_eq!(states[3]["overlay"]["type"], "none");
    assert_eq!(states[3]["tabs"][0]["in_progress"], Value::Null);
    let summaries = |state: &Value| -> Vec<String> {
        state["tabs"][0]["commits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["summary"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(summaries(states[3]), ["C3", "Second", "C1"]);
    assert!(!repo.join("f5.txt").exists());
    assert!(!repo.join(".git/katana-rebase").exists());

    // The menu's Reword opens the dialog with that commit set to reword.
    let reword = &states[4]["overlay"];
    assert_eq!(reword["rows"][0]["action"], "reword", "{reword}");
    assert_eq!(reword["rows"][0]["message"], "C3");

    // Moved down: C3 now comes before Second.
    assert_eq!(summaries(states[5]), ["Second", "C3", "C1"]);
    assert_eq!(
        git_out(&repo, &["log", "-1", "--format=%B", "HEAD"]),
        "Second\n\nWith a body"
    );
    assert_eq!(
        git_out(&repo, &["show", "--format=", "--name-only", "HEAD~1"]),
        "f3.txt\nf4.txt"
    );
    assert_eq!(states[5]["overlay"]["type"], "none");

    assert!(
        states[6]["overlay"]["error"]
            .as_str()
            .is_some_and(|e| e.contains("no commit before it")),
        "{}",
        states[6]["overlay"]
    );
}

#[test]
fn scripted_ui_interactive_rebase_stops_on_conflicts() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let repo = temp_dir("rebase-i-conflict");
    run_git(&repo, &["init", "-q", "-b", "main"]);
    run_git(&repo, &["config", "user.email", "ui@test.local"]);
    run_git(&repo, &["config", "user.name", "UI Test"]);
    for n in 1..=3 {
        std::fs::write(repo.join("f.txt"), format!("{n}\n")).unwrap();
        run_git(&repo, &["add", "."]);
        run_git(&repo, &["commit", "-qm", &format!("C{n}")]);
    }
    let head = git_out(&repo, &["rev-parse", "HEAD"]);
    let responses = run_ui_script(
        "rebase-i-conflict",
        &format!(
            concat!(
                "open {repo}\n",
                "wait\n",
                "rebase-i HEAD~1\n",
                "wait\n",
                "rebase-move 0 down\n",
                "dialog-submit\n",
                "wait\n",
                "state\n",
                "abort-op\n",
                "dialog-confirm\n",
                "wait\n",
                "state\n",
                "quit\n",
            ),
            repo = repo.display(),
        ),
    );
    let states: Vec<&Value> = responses
        .iter()
        .filter_map(|r| r.get("result"))
        .filter(|r| r.get("tabs").is_some())
        .collect();
    assert_eq!(
        states[0]["tabs"][0]["in_progress"], "rebase",
        "{responses:?}"
    );
    assert_eq!(states[1]["tabs"][0]["in_progress"], Value::Null);
    assert_eq!(git_out(&repo, &["rev-parse", "HEAD"]), head);
    assert!(!repo.join(".git/katana-rebase").exists());
}

#[test]
fn scripted_ui_interactive_rebase_is_safe_to_skip_and_refuses_stale_plans() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let repo = temp_dir("rebase-i-safe");
    run_git(&repo, &["init", "-q", "-b", "main"]);
    run_git(&repo, &["config", "user.email", "ui@test.local"]);
    run_git(&repo, &["config", "user.name", "UI Test"]);
    // Squash messages keep no comments whatever the cleanup setting.
    run_git(&repo, &["config", "commit.cleanup", "whitespace"]);
    for n in 1..=3 {
        std::fs::write(repo.join("f.txt"), format!("{n}\n")).unwrap();
        run_git(&repo, &["add", "."]);
        run_git(&repo, &["commit", "-qm", &format!("C{n}")]);
    }
    std::fs::write(repo.join("late.txt"), "late\n").unwrap();
    let responses = run_ui_script(
        "rebase-i-safe",
        &format!(
            concat!(
                "open {repo}\n",
                "wait\n",
                // Rows: C3, C2. C3 first conflicts; skipping it must not
                // give C2's new message to another commit.
                "rebase-i HEAD~1\n",
                "wait\n",
                "rebase-action 1 reword\n",
                "rebase-message 1 #2 Second\n",
                "rebase-move 0 down\n",
                "dialog-submit\n",
                "wait\n",
                "state\n",
                "skip-op\n",
                "wait\n",
                "state\n",
                // A commit made while the dialog is open stops the rebase.
                "rebase-i HEAD\n",
                "wait\n",
                "stage late.txt\n",
                "message Late\n",
                "commit\n",
                "wait\n",
                "rebase-action 0 drop\n",
                "dialog-submit\n",
                "wait\n",
                "state\n",
                // Squash with commit.cleanup=whitespace.
                "rebase-i HEAD~1\n",
                "wait\n",
                "rebase-action 0 squash\n",
                "dialog-submit\n",
                "wait\n",
                "state\n",
                "quit\n",
            ),
            repo = repo.display(),
        ),
    );
    let states: Vec<&Value> = responses
        .iter()
        .filter_map(|r| r.get("result"))
        .filter(|r| r.get("tabs").is_some())
        .collect();
    assert_eq!(
        states[0]["tabs"][0]["in_progress"], "rebase",
        "{responses:?}"
    );
    assert_eq!(
        states[1]["tabs"][0]["in_progress"],
        Value::Null,
        "{responses:?}"
    );
    let summaries = |state: &Value| -> Vec<String> {
        state["tabs"][0]["commits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["summary"].as_str().unwrap().to_string())
            .collect()
    };
    // C3 skipped; C2 reworded (its '#' line kept); C1 untouched.
    assert_eq!(summaries(states[1]), ["#2 Second", "C1"]);
    assert_eq!(summaries(states[2]), ["Late", "#2 Second", "C1"]);
    // The stale plan was refused: Late is still there.
    assert!(
        states[2]["toasts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["message"].as_str().unwrap().contains("changed since")),
        "{}",
        states[2]["toasts"]
    );
    // The squash happened last: Late melded into "#2 Second", no comments.
    let last = git_out(&repo, &["log", "-1", "--format=%B"]);
    assert!(!last.contains("# This is a combination"), "{last}");
    assert!(
        last.contains("#2 Second") && last.contains("Late"),
        "{last}"
    );
}

fn tab_states(responses: &[Value]) -> Vec<Value> {
    responses
        .iter()
        .filter_map(|r| r.get("result"))
        .filter(|r| r.get("tabs").is_some())
        .map(|r| r["tabs"][0].clone())
        .collect()
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .unwrap_or_else(|| panic!("not a list: {value}"))
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect()
}

fn git_rev(repo: &Path, rev: &str) -> String {
    String::from_utf8_lossy(&git_cmd(repo, &["rev-parse", rev]).output().unwrap().stdout)
        .trim()
        .to_string()
}

#[test]
fn scripted_ui_compares_git_revisions() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    // main: Initial, Base, Main moves on; feature: Base, F1, F2.
    let repo = make_git_repo("compare-git");
    run_git(&repo, &["checkout", "-q", "--", "notes.txt"]);
    std::fs::write(repo.join("base.txt"), "base\n").unwrap();
    run_git(&repo, &["add", "base.txt"]);
    run_git(&repo, &["commit", "-qm", "Base"]);
    run_git(&repo, &["checkout", "-qb", "feature"]);
    for n in 1..=2 {
        std::fs::write(repo.join("feature.txt"), format!("{n}\n")).unwrap();
        run_git(&repo, &["add", "feature.txt"]);
        run_git(&repo, &["commit", "-qm", &format!("F{n}")]);
    }
    run_git(&repo, &["checkout", "-q", "main"]);
    std::fs::write(repo.join("main.txt"), "a\nb\nc\n").unwrap();
    run_git(&repo, &["add", "main.txt"]);
    run_git(&repo, &["commit", "-qm", "Main moves on"]);
    let base = git_rev(&repo, "main~1");
    let f1 = git_rev(&repo, "feature~1");
    let f2 = git_rev(&repo, "feature");

    let responses = run_ui_script(
        "compare-git",
        &format!(
            concat!(
                "open {repo}\n",
                "wait\n",
                "compare main...feature\n",
                "wait\n",
                "state\n",
                "compare main..feature\n",
                "wait\n",
                "state\n",
                // A commit in the comparison shows its own changes.
                "select-commit 1\n",
                "wait\n",
                "state\n",
                // The sidebar offers the comparison with the current branch.
                "compare-clear\n",
                "state\n",
                "sidebar-menu branch:feature\n",
                "menu-run Compare with 'main'\n",
                "wait\n",
                "state\n",
                // A bad revision reports the error.
                "compare nope..main\n",
                "wait\n",
                "state\n",
                "compare --output=x\n",
                // The Changes tab follows a new comparison.
                "detail-tab changes\n",
                "compare main...feature\n",
                "wait\n",
                "select-change 0\n",
                "state\n",
                "compare main~1..main\n",
                "wait\n",
                "state\n",
                "select-change 0\n",
                "state\n",
                // The All Changes row is not a commit for other commands.
                "palette-open\n",
                "palette-query selected commit\n",
                "state\n",
                "quit\n",
            ),
            repo = repo.display()
        ),
    );
    let failed: Vec<&Value> = responses.iter().filter(|r| r["ok"] != true).collect();
    assert_eq!(failed.len(), 1, "only the option is refused: {responses:?}");
    let tabs = tab_states(&responses);
    let palette = responses
        .iter()
        .rev()
        .find_map(|r| r["result"]["overlay"]["items"].as_array())
        .expect("palette state");
    assert!(!palette.is_empty());
    assert!(
        palette
            .iter()
            .filter(|item| item["label"].as_str().unwrap().contains("selected commit"))
            .all(|item| item["enabled"] == false),
        "{palette:?}"
    );
    // A new comparison's first file, not the previous one's.
    assert_eq!(
        tabs[6]["change_view"]["lines"], 7,
        "{}",
        tabs[6]["change_view"]
    );
    // Cleared, or already showing the new comparison's file.
    assert!(
        tabs[7]["change_view"].is_null() || tabs[7]["change_view"]["lines"] == 9,
        "{}",
        tabs[7]["change_view"]
    );
    assert_eq!(
        tabs[8]["change_view"]["lines"], 9,
        "{}",
        tabs[8]["change_view"]
    );

    // Since the branch point: the feature's commits and file only.
    let since = &tabs[0];
    assert_eq!(since["compare"]["label"], "main...feature");
    assert_eq!(
        strings(&since["compare"]["ids"]),
        vec![f2.clone(), f1.clone()]
    );
    assert_eq!(since["compare"]["from_id"], base.as_str());
    assert_eq!(strings(&since["compare"]["files"]), vec!["feature.txt"]);
    // All Changes is selected and shows the combined diff.
    assert_eq!(
        since["selected_commit"], "(all changes)",
        "{}",
        since["compare"]
    );
    assert_eq!(since["detail_files"][0]["path"], "feature.txt");

    // Two dots: every difference, so main's own file shows too.
    let between = &tabs[1];
    assert_eq!(
        strings(&between["compare"]["ids"]),
        vec![f2.clone(), f1.clone()]
    );
    assert_eq!(
        strings(&between["compare"]["files"]),
        vec!["feature.txt", "main.txt"]
    );

    let commit = &tabs[2];
    assert_eq!(commit["selected_commit"], f2.as_str());
    assert_eq!(commit["detail_message"], "F2");

    assert!(tabs[3]["compare"].is_null());
    assert_eq!(tabs[4]["compare"]["label"], "main...feature");
    assert_eq!(strings(&tabs[4]["compare"]["ids"]), vec![f2, f1]);

    assert!(
        tabs[5]["compare"]["error"]
            .as_str()
            .is_some_and(|e| e.contains("nope")),
        "{}",
        tabs[5]["compare"]
    );
}

#[test]
fn scripted_ui_compares_jj_revisions() {
    if !display_available() || !jj_available() {
        eprintln!("skipping UI script test: no display server or jj");
        return;
    }
    let repo = temp_dir("compare-jj");
    run_jj(&repo, &["git", "init", "--colocate"]);
    std::fs::write(repo.join("base.txt"), "base\n").unwrap();
    run_jj(&repo, &["commit", "-m", "Base"]);
    run_jj(&repo, &["bookmark", "create", "base", "-r", "@-"]);
    for n in 1..=2 {
        std::fs::write(repo.join("feature.txt"), format!("{n}\n")).unwrap();
        run_jj(&repo, &["commit", "-m", &format!("F{n}")]);
    }
    run_jj(&repo, &["bookmark", "create", "feature", "-r", "@-"]);
    run_jj(&repo, &["new", "base"]);
    std::fs::write(repo.join("other.txt"), "other\n").unwrap();
    run_jj(&repo, &["commit", "-m", "Elsewhere"]);
    let ids = |revset: &str| -> Vec<String> {
        let out = Command::new("jj")
            .current_dir(&repo)
            .env("JJ_CONFIG", empty_config_path())
            .args([
                "log",
                "--no-graph",
                "-r",
                revset,
                "-T",
                "commit_id ++ \"\\n\"",
            ])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::to_string)
            .collect()
    };
    let feature = ids("base..feature");
    let base = ids("base").remove(0);

    let responses = run_ui_script(
        "compare-jj",
        &format!(
            concat!(
                "open {repo}\n",
                "wait\n",
                "compare @...feature\n",
                "wait\n",
                "state\n",
                "compare-clear\n",
                "sidebar-menu branch:feature\n",
                "menu-run Compare with '@'\n",
                "wait\n",
                "state\n",
                "quit\n",
            ),
            repo = repo.display()
        ),
    );
    assert!(
        responses.iter().all(|r| r["ok"] == true),
        "every command should succeed: {responses:?}"
    );
    let tabs = tab_states(&responses);
    for tab in &tabs[..2] {
        assert_eq!(
            strings(&tab["compare"]["ids"]),
            feature,
            "{}",
            tab["compare"]
        );
        assert_eq!(tab["compare"]["from_id"], base.as_str());
        assert_eq!(strings(&tab["compare"]["files"]), vec!["feature.txt"]);
        assert_eq!(tab["selected_commit"], "(all changes)");
    }
    assert_eq!(tabs[1]["compare"]["label"], "@...feature");
}

#[test]
fn scripted_ui_jj_splits_squashes_and_absorbs() {
    if !display_available() || !jj_available() {
        eprintln!("skipping UI script test: no display server or jj");
        return;
    }
    let repo = temp_dir("jj-squash");
    run_jj(&repo, &["git", "init"]);
    std::fs::write(repo.join("f.txt"), "1\n2\n3\n").unwrap();
    run_jj(&repo, &["commit", "-m", "Root work"]);
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    std::fs::write(repo.join("b.txt"), "b\n").unwrap();
    run_jj(&repo, &["commit", "-m", "Two files"]);

    let mut child = katana_cmd()
        .env("JJ_USER", "UI Test")
        .env("JJ_EMAIL", "ui@test.local")
        .arg("--control")
        .arg(repo.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana --control");
    let mut stdin = child.stdin.take().expect("child stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("child stdout"));
    let mut send = |command: &str| -> Value {
        writeln!(stdin, "{command}").unwrap();
        stdin.flush().unwrap();
        let response = read_line_value(&mut reader);
        assert_eq!(response["ok"], true, "{command}: {response}");
        response["result"].clone()
    };
    // `summary | files` for every visible change, newest first.
    let shape = || {
        run_jj(
            &repo,
            &[
                "log",
                "--no-graph",
                "-r",
                "::@ & ~root()",
                "-T",
                "description.first_line() ++ \" | \" ++ self.diff().files().map(|f| f.path()).join(\",\") ++ \"\\n\"",
            ],
        )
    };
    let id_of = |send: &mut dyn FnMut(&str) -> Value, summary: &str| {
        send("state")["tabs"][0]["commits"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["summary"] == summary)
            .unwrap_or_else(|| panic!("no {summary}"))["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let open_files = |send: &mut dyn FnMut(&str) -> Value, id: &str, item: &str| {
        send(&format!("context-menu {id}"));
        send(&format!("menu-run {item}"));
        let started = Instant::now();
        while send("state")["overlay"]["type"] != "files" {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "no files dialog"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    send("wait");
    // Split a.txt off "Two files".
    let two = id_of(&mut send, "Two files");
    open_files(&mut send, &two, "Split...");
    assert_eq!(
        send("state")["overlay"]["files"],
        serde_json::json!(["a.txt", "b.txt"])
    );
    send("files-toggle a.txt");
    send("files-split Just a");
    send("wait");
    let log = shape();
    assert!(
        log.contains("Two files | b.txt\nJust a | a.txt\nRoot work | f.txt"),
        "{log}"
    );

    // Squash b.txt into the parent ("Just a"); "Two files" empties and goes.
    let two = id_of(&mut send, "Two files");
    open_files(&mut send, &two, "Squash > Choose Files...");
    send("files-toggle b.txt");
    send("files-squash");
    send("wait");
    let log = shape();
    assert!(log.contains("| a.txt,b.txt"), "{log}");
    assert!(!log.contains("Two files | b.txt"), "{log}");

    // Squash Into...: a new change into "Root work".
    std::fs::write(repo.join("c.txt"), "c\n").unwrap();
    run_jj(&repo, &["commit", "-m", "Cee"]);
    send("refresh");
    send("wait");
    let cee = id_of(&mut send, "Cee");
    send(&format!("context-menu {cee}"));
    send("menu-run Squash > Into...");
    let root_change = send("state")["tabs"][0]["commits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["summary"] == "Root work")
        .unwrap()["change_id"]
        .as_str()
        .unwrap()
        .to_string();
    send(&format!("dialog-submit {root_change}"));
    send("wait");
    let log = shape();
    assert!(
        log.contains("| c.txt,f.txt") || log.contains("| f.txt,c.txt"),
        "{log}"
    );

    // Absorb: a line edit in the working copy goes to "Root work", which
    // wrote that line.
    std::fs::write(repo.join("f.txt"), "1\nTWO\n3\n").unwrap();
    send("refresh");
    send("wait");
    let working = send("state")["tabs"][0]["commits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["is_working_copy"] == true)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    send(&format!("context-menu {working}"));
    send("menu-run Absorb Into Ancestors");
    send("wait");
    let root_f = run_jj(&repo, &["file", "show", "-r", &root_change, "f.txt"]);
    assert_eq!(root_f, "1\nTWO\n3\n", "{}", send("state")["toasts"]);

    // A rename is one row and moves whole when split off.
    std::fs::rename(repo.join("c.txt"), repo.join("moved.txt")).unwrap();
    std::fs::write(repo.join("other.txt"), "o\n").unwrap();
    run_jj(&repo, &["describe", "-m", "Rename and more"]);
    send("refresh");
    send("wait");
    let renamed = id_of(&mut send, "Rename and more");
    open_files(&mut send, &renamed, "Split...");
    let files = send("state")["overlay"]["files"].clone();
    assert!(files.to_string().contains("c.txt -> moved.txt"), "{files}");
    send("files-toggle c.txt -> moved.txt");
    send("files-split Just the rename");
    send("wait");
    let statuses = run_jj(
        &repo,
        &[
            "log",
            "--no-graph",
            "-r",
            "description(substring:\"Just the rename\")",
            "-T",
            "self.diff().files().map(|f| f.status() ++ \" \" ++ f.path()).join(\",\")",
        ],
    );
    assert_eq!(
        statuses.trim(),
        "renamed moved.txt",
        "a whole rename, not a copy"
    );

    // Squash > Into Parent: the rest joins it, descriptions combined.
    let rest = id_of(&mut send, "Rename and more");
    send(&format!("context-menu {rest}"));
    send("menu-run Squash > Into Parent");
    send("wait");
    let description = run_jj(
        &repo,
        &[
            "log",
            "--no-graph",
            "-r",
            "description(substring:\"Just the rename\")",
            "-T",
            "description",
        ],
    );
    assert!(
        description.contains("Just the rename") && description.contains("Rename and more"),
        "{description}"
    );
    send("quit");
    let _ = wait_with_timeout(child, Duration::from_secs(10));
}

#[test]
fn scripted_ui_jj_restores_and_reverts_operations() {
    if !display_available() || !jj_available() {
        eprintln!("skipping UI script test: no display server or jj");
        return;
    }
    let repo = temp_dir("jj-oplog");
    run_jj(&repo, &["git", "init"]);
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    run_jj(&repo, &["commit", "-m", "First"]);
    run_jj(&repo, &["bookmark", "create", "keep", "-r", "@-"]);
    std::fs::write(repo.join("b.txt"), "b\n").unwrap();
    run_jj(&repo, &["commit", "-m", "Second"]);
    run_jj(&repo, &["bookmark", "create", "later", "-r", "@-"]);

    let mut child = katana_cmd()
        .env("JJ_USER", "UI Test")
        .env("JJ_EMAIL", "ui@test.local")
        .arg("--control")
        .arg(repo.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana --control");
    let mut stdin = child.stdin.take().expect("child stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("child stdout"));
    let mut send = |command: &str| -> Value {
        writeln!(stdin, "{command}").unwrap();
        stdin.flush().unwrap();
        let response = read_line_value(&mut reader);
        assert_eq!(response["ok"], true, "{command}: {response}");
        response["result"].clone()
    };
    let bookmarks = || {
        run_jj(&repo, &["bookmark", "list", "-T", "name ++ \"\\n\""])
            .lines()
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    send("wait");
    send("section ops");
    let ops = send("state")["tabs"][0]["operations"].clone();
    let find = |ops: &Value, needle: &str| {
        ops.as_array()
            .unwrap()
            .iter()
            .position(|o| o["description"].as_str().unwrap_or("").contains(needle))
    };
    assert!(!ops[0]["ago"].as_str().unwrap().is_empty(), "{ops}");
    assert!(
        ops.as_array().unwrap().iter().all(|o| !o["id"]
            .as_str()
            .unwrap()
            .bytes()
            .all(|b| b == b'0')),
        "the root operation is not listed: {ops}"
    );
    // Revert the operation that created `keep` alone: `later` stays.
    let created_keep = find(&ops, "create bookmark keep").expect("keep op");
    send(&format!("op-revert {created_keep}"));
    assert_eq!(send("state")["overlay"]["title"], "Revert operation");
    send("dialog-confirm");
    send("wait");
    assert_eq!(bookmarks(), ["later"], "{}", send("state")["toasts"]);

    // Restore to before `later` existed: both bookmark changes are undone.
    let ops = send("state")["tabs"][0]["operations"].clone();
    let before_later = find(&ops, "create bookmark later").expect("later op") + 1;
    send(&format!("op-restore {before_later}"));
    assert_eq!(
        send("state")["overlay"]["title"],
        "Restore to an earlier operation"
    );
    send("dialog-confirm");
    send("wait");
    assert_eq!(bookmarks(), ["keep"]);
    // Restoring to the newest operation (the current state) does nothing.
    send("op-restore 0");
    assert_eq!(send("state")["overlay"]["type"], "none");

    // Reverting a working-copy snapshot says it discards those edits.
    std::fs::write(repo.join("draft.txt"), "draft\n").unwrap();
    send("refresh");
    send("wait");
    send("section ops");
    let ops = send("state")["tabs"][0]["operations"].clone();
    let snapshot = find(&ops, "snapshot working copy").expect("snapshot op");
    send(&format!("op-revert {snapshot}"));
    let message = send("state")["overlay"]["message"].to_string();
    assert!(
        message.contains("discards the uncommitted edits"),
        "{message}"
    );
    send("dialog-cancel");

    // A revert that leaves a conflict (the bookmark moved since) says so.
    run_jj(&repo, &["bookmark", "create", "moving", "-r", "@-"]);
    run_jj(
        &repo,
        &[
            "bookmark",
            "set",
            "moving",
            "-r",
            "@--",
            "--allow-backwards",
        ],
    );
    send("refresh");
    send("wait");
    let ops = send("state")["tabs"][0]["operations"].clone();
    let created = find(&ops, "create bookmark moving").expect("create op");
    send(&format!("op-revert {created}"));
    send("dialog-confirm");
    send("wait");
    let toasts = send("state")["toasts"].to_string();
    assert!(toasts.contains("left conflicts"), "{toasts}");
    send("quit");
    let _ = wait_with_timeout(child, Duration::from_secs(10));
}

#[test]
fn scripted_ui_jj_rebases_changes() {
    if !display_available() || !jj_available() {
        eprintln!("skipping UI script test: no display server or jj");
        return;
    }
    let repo = temp_dir("jj-rebase");
    run_jj(&repo, &["git", "init"]);
    std::fs::write(repo.join("f.txt"), "base\n").unwrap();
    run_jj(&repo, &["commit", "-m", "Root"]);
    std::fs::write(repo.join("f.txt"), "from A\n").unwrap();
    run_jj(&repo, &["commit", "-m", "Alpha"]);
    std::fs::write(repo.join("b.txt"), "b\n").unwrap();
    run_jj(&repo, &["commit", "-m", "Bravo"]);
    run_jj(&repo, &["new", "description(substring:\"Root\")"]);
    std::fs::write(repo.join("f.txt"), "from side\n").unwrap();
    run_jj(&repo, &["commit", "-m", "Side"]);
    run_jj(&repo, &["edit", "description(substring:\"Bravo\")"]);

    let mut child = katana_cmd()
        .env("JJ_USER", "UI Test")
        .env("JJ_EMAIL", "ui@test.local")
        .arg("--control")
        .arg(repo.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana --control");
    let mut stdin = child.stdin.take().expect("child stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("child stdout"));
    let mut send = |command: &str| -> Value {
        writeln!(stdin, "{command}").unwrap();
        stdin.flush().unwrap();
        let response = read_line_value(&mut reader);
        assert_eq!(response["ok"], true, "{command}: {response}");
        response["result"].clone()
    };
    let parent_of = |summary: &str| {
        run_jj(
            &repo,
            &[
                "log",
                "--no-graph",
                "-r",
                &format!("description(substring:\"{summary}\")"),
                "-T",
                "parents.map(|p| p.description().first_line()).join(\",\")",
            ],
        )
        .trim()
        .to_string()
    };
    let id_of = |send: &mut dyn FnMut(&str) -> Value, summary: &str| {
        send("state")["tabs"][0]["commits"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["summary"] == summary)
            .unwrap_or_else(|| panic!("no {summary}"))
            .clone()
    };
    send("wait");
    // B alone onto Side, by change id.
    let b = id_of(&mut send, "Bravo");
    let side = id_of(&mut send, "Side");
    send(&format!("context-menu {}", b["id"].as_str().unwrap()));
    send("menu-run Rebase > This Change Onto...");
    // Opens after checking trunk(): with no remote main branch it would be
    // the root commit, so it is not offered.
    let started = Instant::now();
    let overlay = loop {
        let overlay = send("state")["overlay"].clone();
        if overlay["type"] != "none" || started.elapsed() > Duration::from_secs(10) {
            break overlay;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(overlay["title"], "Rebase", "{overlay}");
    assert_eq!(overlay["value"], "");
    send(&format!(
        "dialog-submit {}",
        side["change_id"].as_str().unwrap()
    ));
    send("wait");
    assert_eq!(parent_of("Bravo"), "Side", "{}", send("state")["toasts"]);
    assert_eq!(parent_of("Alpha"), "Root");

    // Alpha (with descendants) onto Side: both change f.txt, so jj records a
    // conflict, and the toast says so.
    let a = id_of(&mut send, "Alpha");
    send(&format!("context-menu {}", a["id"].as_str().unwrap()));
    send("menu-run Rebase > With Descendants Onto...");
    let started = Instant::now();
    while send("state")["overlay"]["type"] == "none" {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "no rebase prompt"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    send(&format!(
        "dialog-submit {}",
        side["change_id"].as_str().unwrap()
    ));
    send("wait");
    assert_eq!(parent_of("Alpha"), "Side");
    let toasts = send("state")["toasts"].to_string();
    assert!(toasts.contains("new conflicts"), "{toasts}");

    // Rebase Current Branch Here (-b @): @ is Bravo, on Side; onto Alpha,
    // the part of @'s branch not already under Alpha (Bravo) moves.
    // Not offered on an ancestor of @ (Side), where nothing would move.
    let side_id = id_of(&mut send, "Side")["id"].as_str().unwrap().to_string();
    let side_menu = send(&format!("context-menu {side_id}"));
    assert!(
        !side_menu.to_string().contains("Rebase Current Branch Here"),
        "{side_menu}"
    );
    send("menu-close");
    let alpha = id_of(&mut send, "Alpha");
    send(&format!("context-menu {}", alpha["id"].as_str().unwrap()));
    send("menu-run Rebase Current Branch Here");
    send("wait");
    assert_eq!(parent_of("Bravo"), "Alpha", "{}", send("state")["toasts"]);
    send("quit");
    let _ = wait_with_timeout(child, Duration::from_secs(10));
}

#[test]
fn scripted_ui_jj_describes_any_change() {
    if !display_available() || !jj_available() {
        eprintln!("skipping UI script test: no display server or jj");
        return;
    }
    let repo = temp_dir("jj-describe");
    run_jj(&repo, &["git", "init"]);
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    run_jj(&repo, &["commit", "-m", "Old summary\n\nOld body line"]);
    std::fs::write(repo.join("b.txt"), "b\n").unwrap();
    run_jj(&repo, &["commit", "-m", "Later change"]);

    let mut child = katana_cmd()
        .env("JJ_USER", "UI Test")
        .env("JJ_EMAIL", "ui@test.local")
        .arg("--control")
        .arg(repo.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana --control");
    let mut stdin = child.stdin.take().expect("child stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("child stdout"));
    let mut send = |command: &str| -> Value {
        writeln!(stdin, "{command}").unwrap();
        stdin.flush().unwrap();
        let response = read_line_value(&mut reader);
        assert_eq!(response["ok"], true, "{command}: {response}");
        response["result"].clone()
    };
    send("wait");
    let find = |state: &Value, summary: &str| {
        state["tabs"][0]["commits"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["summary"] == summary)
            .cloned()
    };
    let state = send("state");
    let old = find(&state, "Old summary").expect("old change");
    let old_change = old["change_id"].as_str().unwrap().to_string();
    // A change two below the working copy, not `@`.
    send(&format!("context-menu {}", old["id"].as_str().unwrap()));
    send("menu-run Describe...");
    // The description loads first, then the dialog opens.
    let started = Instant::now();
    let state = loop {
        let state = send("state");
        if state["overlay"]["type"] == "describe" || started.elapsed() > Duration::from_secs(10) {
            break state;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    // Filled with the whole description, not just the summary.
    assert_eq!(
        state["overlay"]["text"], "Old summary\n\nOld body line",
        "{}",
        state["overlay"]
    );
    send("dialog-submit New summary\\n\\nNew body");
    send("wait");
    let state = send("state");
    let renamed = find(&state, "New summary").expect("described");
    assert_eq!(
        renamed["change_id"],
        old_change.as_str(),
        "same change, new description"
    );
    assert!(find(&state, "Later change").is_some(), "descendants kept");
    let body = run_jj(
        &repo,
        &["log", "--no-graph", "-r", &old_change, "-T", "description"],
    );
    assert_eq!(body.trim_end(), "New summary\n\nNew body");

    let open_describe = |send: &mut dyn FnMut(&str) -> Value, id: &str| {
        send(&format!("context-menu {id}"));
        send("menu-run Describe...");
        let started = Instant::now();
        while send("state")["overlay"]["type"] != "describe" {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "no describe dialog"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    // The working copy, edited after the dialog opened: jj snapshots a new
    // commit, but describing by change id keeps one, non-divergent change.
    let working = send("state")["tabs"][0]["commits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["is_working_copy"] == true)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    open_describe(&mut send, &working);
    std::fs::write(repo.join("late.txt"), "edited while describing\n").unwrap();
    // Starting with `-`: text, not an option.
    send("dialog-submit - bullet first\\n\\nbody");
    send("wait");
    let log = run_jj(
        &repo,
        &[
            "log",
            "--no-graph",
            "-r",
            "all()",
            "-T",
            r#"if(divergent, "DIVERGENT ", "") ++ description.first_line() ++ "\n""#,
        ],
    );
    assert!(!log.contains("DIVERGENT"), "{log}");
    assert!(log.contains("- bullet first"), "{log}");
    let files = run_jj(&repo, &["file", "list", "-r", "@"]);
    assert!(
        files.contains("late.txt"),
        "the edit stays in the described change: {files}"
    );

    // Saving it unchanged does nothing.
    let before = run_jj(&repo, &["op", "log", "--no-graph", "-T", "id ++ \"\\n\""])
        .lines()
        .count();
    send("refresh");
    send("wait");
    let state = send("state");
    let renamed = find(&state, "New summary").unwrap();
    open_describe(&mut send, renamed["id"].as_str().unwrap());
    send("dialog-submit");
    send("wait");
    let after = run_jj(&repo, &["op", "log", "--no-graph", "-T", "id ++ \"\\n\""])
        .lines()
        .count();
    // A refresh may snapshot the working copy, but nothing is described.
    let described = run_jj(
        &repo,
        &[
            "op",
            "log",
            "--no-graph",
            "-n",
            "3",
            "-T",
            "description ++ \"\\n\"",
        ],
    );
    assert!(
        !described
            .lines()
            .take(after - before)
            .any(|l| l.contains("describe")),
        "{described}"
    );
    send("quit");
    let _ = wait_with_timeout(child, Duration::from_secs(10));
}

fn remote_branches(bare: &Path) -> Vec<String> {
    let out = git_cmd(
        bare,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
    )
    .output()
    .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_string)
        .collect()
}

#[test]
fn scripted_ui_jj_push_creates_new_bookmarks_and_changes() {
    if !display_available() || !jj_available() {
        eprintln!("skipping UI script test: no display server or jj");
        return;
    }
    let bare = temp_dir("jj-push-remote");
    run_git(&bare, &["init", "-q", "--bare"]);
    let repo = temp_dir("jj-push");
    run_jj(&repo, &["git", "init"]);
    run_jj(
        &repo,
        &[
            "git",
            "remote",
            "add",
            "origin",
            &bare.path().display().to_string(),
        ],
    );
    std::fs::write(repo.join("old.txt"), "old\n").unwrap();
    run_jj(&repo, &["commit", "-m", "Old work"]);
    // A local-only bookmark away from the working copy: Push leaves it be.
    run_jj(&repo, &["bookmark", "create", "scratch", "-r", "@-"]);
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    run_jj(&repo, &["commit", "-m", "First"]);
    run_jj(&repo, &["bookmark", "create", "feat", "-r", "@-"]);

    let mut child = katana_cmd()
        .env("JJ_USER", "UI Test")
        .env("JJ_EMAIL", "ui@test.local")
        .arg("--control")
        .arg(repo.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana --control");
    let mut stdin = child.stdin.take().expect("child stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("child stdout"));
    let mut send = |command: &str| -> Value {
        writeln!(stdin, "{command}").unwrap();
        stdin.flush().unwrap();
        let response = read_line_value(&mut reader);
        assert_eq!(response["ok"], true, "{command}: {response}");
        response["result"].clone()
    };
    send("wait");
    // Push: `feat` is new, so Katana asks instead of pushing nothing.
    send("push");
    send("wait");
    let overlay = send("state")["overlay"].clone();
    assert_eq!(overlay["title"], "Push bookmark", "{overlay}");
    assert_eq!(overlay["value"], "feat@origin");
    // A bookmark that does not exist keeps the dialog open.
    send("dialog-submit nope@origin");
    assert_eq!(send("state")["overlay"]["title"], "Push bookmark");
    send("dialog-submit feat@origin");
    send("wait");
    assert_eq!(
        remote_branches(&bare),
        ["feat"],
        "{}",
        send("state")["toasts"]
    );
    let state = send("state");
    assert!(
        state["tabs"][0]["branches"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["name"] == "feat@origin"),
        "tracked after the push: {}",
        state["tabs"][0]["branches"]
    );

    // Now tracked: a plain push moves it without asking.
    std::fs::write(repo.join("b.txt"), "b\n").unwrap();
    run_jj(&repo, &["commit", "-m", "Second"]);
    run_jj(&repo, &["bookmark", "set", "feat", "-r", "@-"]);
    send("refresh");
    send("wait");
    send("push");
    send("wait");
    assert_eq!(send("state")["overlay"]["type"], "none");
    let subject = |branch: &str| {
        let out = git_cmd(&bare, &["log", "-1", "--format=%s", branch])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    assert_eq!(subject("feat"), "Second");

    // The menu's Push '<name>' pushes that bookmark only.
    run_git(&bare, &["branch", "other", "feat"]);
    send("fetch");
    send("wait");
    run_jj(&repo, &["bookmark", "track", "other@origin"]);
    std::fs::write(repo.join("d.txt"), "d\n").unwrap();
    run_jj(&repo, &["commit", "-m", "Fourth"]);
    run_jj(&repo, &["bookmark", "set", "feat", "-r", "@-"]);
    run_jj(&repo, &["bookmark", "set", "other", "-r", "@-"]);
    send("refresh");
    send("wait");
    send("sidebar-menu branch:feat");
    send("menu-run Push 'feat'");
    send("wait");
    assert_eq!(subject("feat"), "Fourth");
    assert_eq!(subject("other"), "Second", "other bookmarks stay");

    // An existing remote bookmark that is not tracked: tracked, then pushed.
    run_jj(&repo, &["bookmark", "untrack", "other@origin"]);
    send("refresh");
    send("wait");
    send("sidebar-menu branch:other");
    send("menu-run Push 'other'");
    send("wait");
    assert_eq!(subject("other"), "Fourth", "{}", send("state")["toasts"]);
    assert!(!remote_branches(&bare).contains(&"scratch".to_string()));

    // Push Change from the commit menu: a generated push- bookmark.
    std::fs::write(repo.join("c.txt"), "c\n").unwrap();
    run_jj(&repo, &["commit", "-m", "Third"]);
    send("refresh");
    send("wait");
    let state = send("state");
    let third = state["tabs"][0]["commits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["summary"] == "Third")
        .expect("Third")["id"]
        .as_str()
        .unwrap()
        .to_string();
    send(&format!("context-menu {third}"));
    send("menu-run Push Change (New push- Bookmark)");
    send("wait");
    let branches = remote_branches(&bare);
    assert!(
        branches.iter().any(|b| b.starts_with("push-")),
        "{branches:?} {}",
        send("state")["toasts"]
    );
    send("quit");
    let _ = wait_with_timeout(child, Duration::from_secs(10));
}

#[test]
fn scripted_ui_jj_moves_renames_and_tracks_bookmarks() {
    if !display_available() || !jj_available() {
        eprintln!("skipping UI script test: no display server or jj");
        return;
    }
    let bare = temp_dir("jj-bookmarks-remote");
    run_git(&bare, &["init", "-q", "--bare"]);
    let repo = temp_dir("jj-bookmarks");
    run_jj(&repo, &["git", "init"]);
    run_jj(
        &repo,
        &[
            "git",
            "remote",
            "add",
            "origin",
            &bare.path().display().to_string(),
        ],
    );
    for (file, message) in [("a.txt", "One"), ("b.txt", "Two"), ("c.txt", "Three")] {
        std::fs::write(repo.join(file), "x\n").unwrap();
        run_jj(&repo, &["commit", "-m", message]);
    }
    run_jj(&repo, &["bookmark", "create", "main", "-r", "@---"]);

    let mut child = katana_cmd()
        .env("JJ_USER", "UI Test")
        .env("JJ_EMAIL", "ui@test.local")
        .arg("--control")
        .arg(repo.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana --control");
    let mut stdin = child.stdin.take().expect("child stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("child stdout"));
    let mut send = |command: &str| -> Value {
        writeln!(stdin, "{command}").unwrap();
        stdin.flush().unwrap();
        let response = read_line_value(&mut reader);
        assert_eq!(response["ok"], true, "{command}: {response}");
        response["result"].clone()
    };
    let on = |name: &str| {
        run_jj(
            &repo,
            &[
                "log",
                "--no-graph",
                "-r",
                name,
                "-T",
                "description.first_line()",
            ],
        )
        .trim()
        .to_string()
    };
    send("wait");
    // Sidebar: Move to Parent of Working Copy (where `jj commit` leaves work).
    send("sidebar-menu branch:main");
    send("menu-run Move to Parent of Working Copy");
    send("wait");
    assert_eq!(on("main"), "Three", "{}", send("state")["toasts"]);

    // Commit menu: Move Bookmark Here, backwards (allowed, jj warns).
    let state = send("state");
    let one = state["tabs"][0]["commits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["summary"] == "One")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    send(&format!("context-menu {one}"));
    send("menu-run Move Bookmark Here...");
    let overlay = send("state")["overlay"].clone();
    assert_eq!(overlay["title"], "Move bookmark here", "{overlay}");
    assert_eq!(overlay["value"], "main", "the only bookmark is the guess");
    send("dialog-submit main");
    send("wait");
    assert_eq!(on("main"), "One");

    // Rename; a name in use keeps the dialog open.
    run_jj(&repo, &["bookmark", "create", "taken", "-r", "@-"]);
    send("refresh");
    send("wait");
    send("sidebar-menu branch:main");
    send("menu-run Rename...");
    send("dialog-submit taken");
    assert_eq!(send("state")["overlay"]["title"], "Rename 'main'");
    send("dialog-submit trunk");
    send("wait");
    assert_eq!(on("trunk"), "One");
    let names: Vec<String> = send("state")["tabs"][0]["branches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap().to_string())
        .collect();
    assert!(!names.contains(&"main".to_string()), "{names:?}");

    // A name jj must quote (`#` is revset syntax): moved and renamed.
    run_jj(&repo, &["bookmark", "create", "\"fix#12\"", "-r", "@-"]);
    send("refresh");
    send("wait");
    send("sidebar-menu branch:fix#12");
    send("menu-run Move to Working Copy");
    send("wait");
    assert_eq!(on("\"fix#12\""), "", "now on the (empty) working copy");
    send("sidebar-menu branch:fix#12");
    send("menu-run Rename...");
    send("dialog-submit fix#13");
    send("wait");
    assert_eq!(on("\"fix#13\""), "", "{}", send("state")["toasts"]);

    // Untrack and track a remote bookmark.
    run_jj(&repo, &["git", "push", "--bookmark", "trunk"]);
    send("refresh");
    send("wait");
    let tracked = |send: &mut dyn FnMut(&str) -> Value| {
        send("state")["tabs"][0]["branches"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["name"] == "trunk@origin")
            .map(|b| b["tracked"] == true)
    };
    assert_eq!(tracked(&mut send), Some(true));
    send("sidebar-click remote:origin");
    send("sidebar-menu rbranch:origin:trunk");
    send("menu-run Untrack 'trunk@origin'");
    send("wait");
    assert_eq!(tracked(&mut send), Some(false));
    send("sidebar-menu rbranch:origin:trunk");
    send("menu-run Track 'trunk@origin'");
    send("wait");
    assert_eq!(tracked(&mut send), Some(true));
    send("quit");
    let _ = wait_with_timeout(child, Duration::from_secs(10));
}

#[test]
fn scripted_ui_lists_initializes_opens_and_resets_submodules() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let lib = make_git_repo("submodule-lib");
    run_git(&lib, &["add", "."]);
    run_git(&lib, &["commit", "-qm", "Lib work"]);
    let parent = make_git_repo("submodule-parent");
    let allow = ["-c", "protocol.file.allow=always"];
    let lib_url = lib.path().display().to_string();
    let mut add = allow.to_vec();
    add.extend(["submodule", "add", "-q", &lib_url, "vendor/lib"]);
    run_git(&parent, &add);
    run_git(&parent, &["commit", "-qam", "Add lib"]);
    // A clone without its submodules: "not initialized".
    let clones = temp_dir("submodule-clones");
    let clone = clones.path().join("app");
    run_git(
        clones.path(),
        &["clone", "-q", &parent.path().display().to_string(), "app"],
    );

    let mut child = katana_cmd()
        // Local-path submodules need this (git refuses them by default).
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "protocol.file.allow")
        .env("GIT_CONFIG_VALUE_0", "always")
        .arg("--control")
        .arg(&clone)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana --control");
    let mut stdin = child.stdin.take().expect("child stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("child stdout"));
    let mut send = |command: &str| -> Value {
        writeln!(stdin, "{command}").unwrap();
        stdin.flush().unwrap();
        let response = read_line_value(&mut reader);
        assert_eq!(response["ok"], true, "{command}: {response}");
        response["result"].clone()
    };
    let sidebar_row = |state: &Value, key: &str| {
        state["tabs"][0]["sidebar"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["key"] == key)
            .cloned()
            .unwrap_or(Value::Null)
    };
    send("wait");
    let state = send("state");
    assert_eq!(state["tabs"][0]["submodules"][0]["path"], "vendor/lib");
    assert_eq!(
        state["tabs"][0]["submodules"][0]["state"],
        "not initialized"
    );
    let row = sidebar_row(&state, "submodule:vendor/lib");
    assert_eq!(
        row["note"], "not initialized",
        "{}",
        state["tabs"][0]["sidebar"]
    );

    // Right-click > Initialize and Update.
    let menu = send("sidebar-menu submodule:vendor/lib");
    assert!(menu.to_string().contains("Initialize and Update"), "{menu}");
    send("menu-run Initialize and Update");
    send("wait");
    let state = send("state");
    assert_eq!(
        state["tabs"][0]["submodules"][0]["state"], "up to date",
        "{}",
        state["toasts"]
    );
    assert_eq!(
        sidebar_row(&state, "submodule:vendor/lib")["note"],
        Value::Null
    );
    assert!(clone.join("vendor/lib/notes.txt").is_file());

    // A commit inside it shows as new commits and a changed entry; Discard
    // offers to reset it.
    let inner = clone.join("vendor/lib");
    std::fs::write(inner.join("notes.txt"), "moved on\n").unwrap();
    run_git(
        &inner,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@x",
            "commit",
            "-qam",
            "Inner change",
        ],
    );
    send("refresh");
    send("wait");
    let state = send("state");
    assert_eq!(state["tabs"][0]["submodules"][0]["state"], "new commits");
    assert!(
        state["tabs"][0]["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["path"] == "vendor/lib"),
        "{}",
        state["tabs"][0]["files"]
    );
    send("section changes");
    send("select-file vendor/lib unstaged");
    send("wait");
    let diff = send("state")["tabs"][0]["diff_text"].clone();
    assert!(
        diff.as_str().unwrap_or("").contains("+Subproject commit"),
        "{diff}"
    );
    send("discard vendor/lib");
    assert_eq!(send("state")["overlay"]["title"], "Reset submodule");
    send("dialog-confirm");
    send("wait");
    assert_eq!(
        send("state")["tabs"][0]["submodules"][0]["state"],
        "up to date"
    );

    // Open Submodule: its own tab.
    send("sidebar-menu submodule:vendor/lib");
    send("menu-run Open Submodule");
    send("wait");
    let state = send("state");
    let tabs = state["tabs"].as_array().unwrap();
    assert_eq!(tabs.len(), 2);
    assert!(
        tabs[1]["path"].as_str().unwrap().ends_with("vendor/lib"),
        "{}",
        tabs[1]["path"]
    );
    assert_eq!(state["active"], 1);
    send("quit");
    let _ = wait_with_timeout(child, Duration::from_secs(10));
}

#[test]
fn file_watcher_sees_commits_inside_submodules() {
    if !display_available() {
        eprintln!("skipping UI script test: no display server available");
        return;
    }
    let lib = make_git_repo("watch-sub-lib");
    run_git(&lib, &["add", "."]);
    run_git(&lib, &["commit", "-qm", "Lib work"]);
    let parent = make_git_repo("watch-sub-parent");
    let lib_url = lib.path().display().to_string();
    run_git(
        &parent,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            &lib_url,
            "lib",
        ],
    );
    run_git(&parent, &["commit", "-qam", "Add lib"]);
    let mut child = katana_cmd()
        .env("KATANA_SCRIPT_WATCH", "1")
        .arg("--control")
        .arg(parent.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn katana --control");
    let mut stdin = child.stdin.take().expect("child stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("child stdout"));
    let mut send = |command: &str| -> Value {
        writeln!(stdin, "{command}").unwrap();
        stdin.flush().unwrap();
        read_line_value(&mut reader)
    };
    send("wait");
    poll_state(&mut send, Duration::from_secs(10), &|s| {
        s["tabs"][0]["watching"] == true
    });
    let inner = parent.join("lib");
    std::fs::write(inner.join("notes.txt"), "inner\n").unwrap();
    // The edit first (a working-tree event) ...
    let state = poll_state(&mut send, Duration::from_secs(10), &|s| {
        s["tabs"][0]["submodules"][0]["state"] == "modified"
    });
    assert_eq!(state["tabs"][0]["submodules"][0]["state"], "modified");
    std::thread::sleep(Duration::from_millis(800));
    // ... then the commit, which only touches .git/modules/lib.
    run_git(
        &inner,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@x",
            "commit",
            "-qam",
            "Inner",
        ],
    );
    let state = poll_state(&mut send, Duration::from_secs(10), &|s| {
        s["tabs"][0]["submodules"][0]["state"] == "new commits"
    });
    assert_eq!(
        state["tabs"][0]["submodules"][0]["state"], "new commits",
        "watcher missed a commit inside a submodule"
    );
    let _ = send("quit");
    let _ = child.wait();
}
