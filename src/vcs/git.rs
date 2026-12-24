//! Git backend: talks to the `git` CLI.
mod startup;

mod submodules;

use super::*;
use crate::file_tree::{FileContent, MAX_VIEW_BYTES, classify};
use std::collections::HashSet;
use std::path::Path;

fn open_native(cwd: &Path) -> gix::Result<gix::Repository> {
    gix::open::Options::default()
        .bail_if_untrusted(true)
        // Match status -uall before gix can disable the directory walk.
        .cli_overrides(["status.showUntrackedFiles=all"])
        .open(cwd)
}

fn git_str(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    command_output(cwd, "git", &owned)
}

fn git_owned(cwd: &Path, args: &[String]) -> Result<String, String> {
    command_output(cwd, "git", args)
}

fn git_combined(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    combined_output(cwd, "git", &owned)
}

/// A boolean setting in effect, if set (and not "merges"-style values,
/// which count as true).
fn config_flag(cwd: &Path, key: &str) -> Option<bool> {
    let value = git_str(cwd, &["config", "--get", key]).ok()?;
    Some(config::git_bool(&value) != Some(false))
}

/// Fetches prune deleted remote branches unless `fetch.prune` is false.
fn prune_flag(cwd: &Path) -> &'static str {
    if config_flag(cwd, "fetch.prune") == Some(false) {
        "--no-prune"
    } else {
        "--prune"
    }
}

/// Where a plain `git push` of `local` goes: git's push remote
/// (`pushRemote`, `pushDefault`, the upstream's remote) and branch.
pub fn push_destination(repo: &Repo, local: &str) -> Option<(String, String)> {
    validate_ref_name(local).ok()?;
    let out = git_str(
        &repo.path,
        &[
            "for-each-ref",
            "--format=%(push:remotename)%09%(push)",
            &format!("refs/heads/{local}"),
        ],
    )
    .ok()?;
    let line = out.lines().next()?;
    let (remote, tracking) = line.split_once('\t').unwrap_or((line, ""));
    let remote = remote.trim();
    if remote.is_empty() || remote == "." {
        return None;
    }
    // `%(push)` is empty in a triangular setup, where git pushes to the
    // same name.
    let branch = tracking
        .trim()
        .strip_prefix(&format!("refs/remotes/{remote}/"))
        .unwrap_or(local);
    Some((remote.to_string(), branch.to_string()))
}

/// The remote-tracking commit of `remote`/`branch`, when `local` has
/// diverged from it (it is not an ancestor): a push was rejected because
/// the branch was rewritten, not because of unfetched work.
pub fn diverged_from_tracking(
    repo: &Repo,
    remote: &str,
    branch: &str,
    local: &str,
) -> Option<String> {
    let tracking = format!("refs/remotes/{remote}/{branch}");
    let oid = git_str(&repo.path, &["rev-parse", "--verify", "-q", &tracking]).ok()?;
    let oid = oid.trim().to_string();
    let local_ref = format!("refs/heads/{local}");
    let ancestor = git_str(
        &repo.path,
        &["merge-base", "--is-ancestor", &oid, &local_ref],
    )
    .is_ok();
    (!ancestor).then_some(oid)
}

/// Whether a plain `git pull` rebases here (`pull.rebase`; values such as
/// `merges` or `interactive` rebase too).
pub fn pull_rebases(repo: &Repo) -> bool {
    config_flag(&repo.path, "pull.rebase").unwrap_or(false)
}

/// `git pull` of one remote branch. A merge never opens an editor: there is
/// no terminal to type the message in.
fn pull_args(
    remote: &str,
    remote_branch: &str,
    rebase: bool,
    autostash: bool,
) -> Result<Vec<String>, String> {
    validate_remote_name(remote)?;
    validate_ref_name(remote_branch)?;
    let mut args = vec!["pull".to_string()];
    if rebase {
        args.push("--rebase".to_string());
    } else {
        args.push("--no-rebase".to_string());
        args.push("--no-edit".to_string());
    }
    let stash = if autostash {
        "--autostash"
    } else {
        "--no-autostash"
    };
    args.push(stash.to_string());
    args.push(remote.trim().to_string());
    args.push(format!("refs/heads/{}", remote_branch.trim()));
    Ok(args)
}

/// The remote-tracking commit of `remote`/`branch`, if there is one.
pub fn tracking_commit(repo: &Repo, remote: &str, branch: &str) -> Option<String> {
    let tracking = format!("refs/remotes/{remote}/{branch}");
    git_str(&repo.path, &["rev-parse", "--verify", "-q", &tracking])
        .ok()
        .map(|oid| oid.trim().to_string())
}

fn has_head(cwd: &Path) -> bool {
    git_str(cwd, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_ok()
}

struct StatusInfo {
    branch: String,
    detached: bool,
    oid: Option<String>,
    upstream: Option<String>,
    ahead: u32,
    behind: u32,
    files: Vec<ChangedFile>,
    /// Submodule entries' state, from porcelain v2's `S<c><m><u>` field.
    submodules: HashMap<String, SubmoduleFlags>,
}

/// What `git status` says about a submodule's working tree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SubmoduleFlags {
    pub moved: bool,
    pub modified: bool,
    pub untracked: bool,
}

/// Porcelain v2's `<sub>` field: `N...` for a non-submodule, else
/// `S<c><m><u>` (commit changed, tracked changes, untracked files).
fn submodule_flags(field: &str) -> Option<SubmoduleFlags> {
    let flags = field.strip_prefix('S')?.as_bytes();
    (flags.len() == 3).then(|| SubmoduleFlags {
        moved: flags[0] == b'C',
        modified: flags[1] == b'M',
        untracked: flags[2] == b'U',
    })
}

/// `text` quoted for the POSIX shell git runs editor commands with.
fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// A path as the shell git runs commands with reads it (forward slashes
/// also work for Git for Windows).
fn sh_path(path: &Path) -> String {
    let path = path.to_string_lossy();
    #[cfg(windows)]
    let path = path.replace('\\', "/");
    sh_quote(&path)
}

/// The commits from `rev` to HEAD, for an interactive rebase.
pub fn rebase_plan(repo: &Repo, rev: &str) -> Result<RebasePlan, String> {
    validate_rev(rev)?;
    let cwd = &repo.path;
    if !has_head(cwd) {
        return Err("There are no commits yet".to_string());
    }
    if let Some(kind) = detect_in_progress(cwd) {
        return Err(format!("Finish the {} in progress first", kind.name()));
    }
    let from = git_str(
        cwd,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{}^{{commit}}", rev.trim()),
        ],
    )
    .map(|id| id.trim().to_string())
    .map_err(|_| format!("`{rev}` is not a commit"))?;
    let short: String = from.chars().take(8).collect();
    let head = git_str(cwd, &["rev-parse", "--verify", "HEAD"])?
        .trim()
        .to_string();
    if git_str(cwd, &["merge-base", "--is-ancestor", &from, &head]).is_err() {
        return Err(format!("{short} is not in the current branch"));
    }
    let base = git_str(
        cwd,
        &["rev-parse", "--verify", "--quiet", &format!("{from}^")],
    )
    .ok()
    .map(|id| id.trim().to_string());
    let mut range = vec![head.clone()];
    if let Some(base) = &base {
        range.push(format!("^{base}"));
    }
    let mut args: Vec<String> = [
        "--no-pager",
        "log",
        "--no-show-signature",
        "--topo-order",
        "--no-color",
        "--format=%H%x00%h%x00%P%x00%B%x1e",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    args.extend(range.iter().cloned());
    args.push("--".to_string());
    let raw = git_owned(cwd, &args)?;
    let mut commits = Vec::new();
    for record in raw.split('\x1e') {
        let record = record.trim_start_matches('\n');
        if record.is_empty() {
            continue;
        }
        let fields: Vec<&str> = record.splitn(4, '\0').collect();
        let [id, short_id, parents, message] = fields.as_slice() else {
            continue;
        };
        if parents.split_whitespace().count() > 1 {
            return Err(format!(
                "{short_id} is a merge: interactive rebase works on a linear history"
            ));
        }
        commits.push(RebaseCommit {
            id: id.to_string(),
            short_id: short_id.to_string(),
            message: message.trim_end().to_string(),
        });
    }
    if commits.len() > 300 {
        return Err(format!(
            "That is {} commits: rebase fewer at a time",
            commits.len()
        ));
    }
    // Commits on a remote branch need a force push once rewritten.
    let mut unpushed: Vec<String> = vec!["rev-list".to_string(), "--count".to_string()];
    unpushed.extend(range.iter().cloned());
    unpushed.extend(["--not".to_string(), "--remotes".to_string()]);
    let unpushed: usize = git_owned(cwd, &unpushed)
        .ok()
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or(commits.len());
    let branch = git_str(cwd, &["symbolic-ref", "--short", "-q", "HEAD"])
        .ok()
        .map(|b| b.trim().to_string())
        .filter(|b| !b.is_empty());
    Ok(RebasePlan {
        base,
        head,
        pushed: commits.len().saturating_sub(unpushed),
        commits,
        branch,
    })
}

/// One line of the todo list.
#[derive(Debug, PartialEq, Eq)]
enum TodoLine {
    Pick(String),
    Fixup(String),
    /// Meld in, taking this commit's message (`fixup -C`).
    FixupWithMessage(String),
    Drop(String),
}

/// A commit kept by the rebase and the commits melded into it.
struct TodoGroup<'a> {
    target: &'a RebaseStep,
    melds: Vec<&'a RebaseStep>,
}

/// The groups of `steps` (oldest first), and the dropped commits.
fn todo_groups(steps: &[RebaseStep]) -> (Vec<TodoGroup<'_>>, Vec<&RebaseStep>) {
    let mut groups: Vec<TodoGroup> = Vec::new();
    let mut dropped = Vec::new();
    for step in steps {
        match step.action {
            RebaseAction::Drop => dropped.push(step),
            RebaseAction::Squash | RebaseAction::Fixup => {
                if let Some(group) = groups.last_mut() {
                    group.melds.push(step);
                }
            }
            RebaseAction::Pick | RebaseAction::Reword => groups.push(TodoGroup {
                target: step,
                melds: Vec::new(),
            }),
        }
    }
    (groups, dropped)
}

/// The todo for `steps`. Messages are made here rather than by git (which
/// would want an editor): a reword picks a copy with the new message, and
/// a squash ends with `fixup -C` of a copy carrying the combined message.
/// `message_of` reads a commit's message; `copy` makes a copy of a commit
/// with a message.
fn rebase_todo(
    steps: &[RebaseStep],
    message_of: &mut dyn FnMut(&str) -> Result<String, String>,
    copy: &mut dyn FnMut(&str, &str) -> Result<String, String>,
) -> Result<Vec<TodoLine>, String> {
    let (groups, dropped) = todo_groups(steps);
    let mut todo = Vec::new();
    for group in groups {
        let target = group.target;
        let new_message = target
            .message
            .as_deref()
            .filter(|_| target.action == RebaseAction::Reword);
        todo.push(TodoLine::Pick(match new_message {
            Some(message) => copy(&target.id, message)?,
            None => target.id.clone(),
        }));
        let squashes = group.melds.iter().any(|s| s.action == RebaseAction::Squash);
        for (ix, step) in group.melds.iter().enumerate() {
            if squashes && ix + 1 == group.melds.len() {
                let mut messages = vec![match new_message {
                    Some(message) => message.trim_end().to_string(),
                    None => message_of(&target.id)?,
                }];
                for meld in &group.melds {
                    if meld.action == RebaseAction::Squash {
                        messages.push(message_of(&meld.id)?);
                    }
                }
                let combined = messages.join("\n\n");
                todo.push(TodoLine::FixupWithMessage(copy(&step.id, &combined)?));
            } else {
                todo.push(TodoLine::Fixup(step.id.clone()));
            }
        }
    }
    // Listed so that rebase.missingCommitsCheck sees them.
    todo.extend(dropped.into_iter().map(|s| TodoLine::Drop(s.id.clone())));
    Ok(todo)
}

fn todo_text(todo: &[TodoLine]) -> String {
    todo.iter()
        .map(|line| match line {
            TodoLine::Pick(id) => format!("pick {id}\n"),
            TodoLine::Fixup(id) => format!("fixup {id}\n"),
            TodoLine::FixupWithMessage(id) => format!("fixup -C {id}\n"),
            TodoLine::Drop(id) => format!("drop {id}\n"),
        })
        .collect()
}

/// A copy of `id` with `message`: same tree, parent and author.
fn reworded_copy(cwd: &Path, id: &str, message_file: &Path) -> Result<String, String> {
    let author = git_str(
        cwd,
        &["log", "-1", "--format=%an%x00%ae%x00%ad", "--date=raw", id],
    )?;
    let author: Vec<&str> = author.trim_end_matches('\n').splitn(3, '\0').collect();
    let [name, email, date] = author.as_slice() else {
        return Err(format!("Could not read the author of {id}"));
    };
    let tree = format!("{id}^{{tree}}");
    let mut args = vec!["commit-tree".to_string(), tree];
    if let Ok(parent) = git_str(
        cwd,
        &["rev-parse", "--verify", "--quiet", &format!("{id}^")],
    ) {
        args.extend(["-p".to_string(), parent.trim().to_string()]);
    }
    args.extend([
        "-F".to_string(),
        message_file.to_string_lossy().into_owned(),
    ]);
    let env = vec![
        ("GIT_AUTHOR_NAME".to_string(), name.to_string()),
        ("GIT_AUTHOR_EMAIL".to_string(), email.to_string()),
        ("GIT_AUTHOR_DATE".to_string(), date.to_string()),
    ];
    super::with_env(env, || git_owned(cwd, &args)).map(|id| id.trim().to_string())
}

/// Remove an interactive rebase's files once it is over.
fn finish_rebase(cwd: &Path, result: Result<String, String>) -> Result<String, String> {
    if let Ok(dir) = git_str(cwd, &["rev-parse", "--absolute-git-dir"]) {
        let git_dir = std::path::PathBuf::from(dir.trim());
        if in_progress_at(&git_dir) != Some(InProgressKind::Rebase) {
            let _ = std::fs::remove_dir_all(git_dir.join("katana-rebase"));
        }
    }
    result
}

fn interactive_rebase(
    cwd: &Path,
    base: Option<&str>,
    head: &str,
    branch: Option<&str>,
    steps: &[RebaseStep],
) -> Result<String, String> {
    validate_rebase_steps(steps, base.is_none())?;
    if let Some(base) = base {
        validate_rev(base)?;
    }
    if let Some(kind) = detect_in_progress(cwd) {
        return Err(format!("Finish the {} in progress first", kind.name()));
    }
    // The commits must be the ones the steps were chosen for.
    let current_head = git_str(cwd, &["rev-parse", "--verify", "HEAD"])?;
    let current_branch = git_str(cwd, &["symbolic-ref", "--short", "-q", "HEAD"])
        .ok()
        .map(|b| b.trim().to_string())
        .filter(|b| !b.is_empty());
    if current_head.trim() != head || current_branch.as_deref() != branch {
        return Err("The branch changed since the rebase was set up: open it again".to_string());
    }
    let mut list = vec!["rev-list".to_string(), head.to_string()];
    if let Some(base) = base {
        list.push(format!("^{base}"));
    }
    let mut expected: Vec<String> = git_owned(cwd, &list)?.lines().map(str::to_string).collect();
    let mut given: Vec<String> = steps.iter().map(|s| s.id.clone()).collect();
    expected.sort();
    given.sort();
    if expected != given {
        return Err("The steps do not match the commits being rebased".to_string());
    }

    let git_dir = git_str(cwd, &["rev-parse", "--absolute-git-dir"])?;
    let git_dir = std::path::PathBuf::from(git_dir.trim());
    // The todo; it lives in the repository until the rebase is over.
    let dir = git_dir.join("katana-rebase");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut written = 0;
    let mut copy = |id: &str, message: &str| -> Result<String, String> {
        written += 1;
        let path = dir.join(format!("message-{written}"));
        std::fs::write(&path, format!("{}\n", message.trim_end()))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        reworded_copy(cwd, id, &path)
    };
    let mut message_of = |id: &str| -> Result<String, String> {
        git_str(cwd, &["log", "-1", "--format=%B", id]).map(|m| m.trim_end().to_string())
    };
    let todo = rebase_todo(steps, &mut message_of, &mut copy)?;
    let todo_path = dir.join("todo");
    std::fs::write(&todo_path, todo_text(&todo))
        .map_err(|e| format!("{}: {e}", todo_path.display()))?;
    // git runs the sequence editor with the todo file's path: replace it.
    let editor = format!("cp {}", sh_path(&todo_path));
    let mut args = vec![
        // The todo is replaced, so git's update-ref lines would be lost.
        "-c",
        "rebase.updateRefs=false",
        "rebase",
        "--interactive",
        "--no-autosquash",
    ];
    match base {
        Some(base) => args.push(base),
        None => args.push("--root"),
    }
    let result = super::with_env(vec![("GIT_SEQUENCE_EDITOR".to_string(), editor)], || {
        git_str(cwd, &args)
    });
    finish_rebase(cwd, result)
}

/// Resolve a conflicted file and mark it resolved (`git add`, or `git rm`
/// when the chosen side deleted it).
fn resolve_conflict(cwd: &Path, path: &str, with: &ResolveWith) -> Result<String, String> {
    let file = checked_conflict_path(cwd, path)?;
    let literal = |args: &[&str]| {
        let mut full = vec!["--literal-pathspecs"];
        full.extend_from_slice(args);
        git_str(cwd, &full)
    };
    // The index's stages: "<mode> <id> <stage>\t<path>".
    let stages = literal(&["ls-files", "-u", "--", path])?;
    let stages: Vec<(String, String, String)> = stages
        .lines()
        .filter_map(|l| {
            let (meta, _) = l.split_once('\t')?;
            let mut fields = meta.split_whitespace();
            Some((
                fields.next()?.to_string(),
                fields.next()?.to_string(),
                fields.next()?.to_string(),
            ))
        })
        .collect();
    if stages.is_empty() {
        return Err(format!("`{path}` is not conflicted"));
    }
    let side = match with {
        ResolveWith::Text(text) => {
            write_resolved(&file, path, text)?;
            return literal(&["add", "--", path]);
        }
        ResolveWith::Ours => ("--ours", "2"),
        ResolveWith::Theirs => ("--theirs", "3"),
    };
    match stages.iter().find(|(_, _, stage)| stage == side.1) {
        // A submodule: record that side's commit.
        Some((mode, id, _)) if mode == "160000" => {
            let info = format!("160000,{id},{path}");
            literal(&["update-index", "--cacheinfo", &info])
        }
        Some(_) => {
            literal(&["checkout", side.0, "--", path])?;
            literal(&["add", "--", path])
        }
        // That side deleted the file.
        None => literal(&["rm", "--quiet", "--", path]),
    }
}

fn detect_in_progress(cwd: &Path) -> Option<InProgressKind> {
    let raw = git_str(cwd, &["rev-parse", "--absolute-git-dir"]).ok()?;
    let dir = std::path::PathBuf::from(raw.trim());
    in_progress_at(&dir)
}

fn in_progress_at(dir: &Path) -> Option<InProgressKind> {
    if dir.join("rebase-apply/applying").exists() {
        Some(InProgressKind::Am)
    } else if dir.join("rebase-merge").is_dir() || dir.join("rebase-apply").is_dir() {
        Some(InProgressKind::Rebase)
    } else if dir.join("MERGE_HEAD").exists() {
        Some(InProgressKind::Merge)
    } else if dir.join("CHERRY_PICK_HEAD").exists() {
        Some(InProgressKind::CherryPick)
    } else if dir.join("REVERT_HEAD").exists() {
        Some(InProgressKind::Revert)
    } else {
        None
    }
}

fn read_status(cwd: &Path) -> Result<StatusInfo, String> {
    let raw = git_str(
        cwd,
        &[
            "-c",
            "core.quotePath=false",
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "-uall",
        ],
    )?;
    Ok(parse_status(&raw))
}

fn parse_status(raw: &str) -> StatusInfo {
    let mut info = StatusInfo {
        branch: String::new(),
        detached: false,
        oid: None,
        upstream: None,
        ahead: 0,
        behind: 0,
        files: Vec::new(),
        submodules: HashMap::new(),
    };

    let tokens: Vec<&str> = raw.split('\0').collect();
    let mut index = 0;
    while index < tokens.len() {
        let token = tokens[index];
        index += 1;
        if token.is_empty() {
            continue;
        }
        if let Some(rest) = token.strip_prefix("# ") {
            if let Some(v) = rest.strip_prefix("branch.oid ") {
                if v != "(initial)" {
                    info.oid = Some(v.to_string());
                }
            } else if let Some(v) = rest.strip_prefix("branch.head ") {
                if v == "(detached)" {
                    info.detached = true;
                } else {
                    info.branch = v.to_string();
                }
            } else if let Some(v) = rest.strip_prefix("branch.upstream ") {
                info.upstream = Some(v.to_string());
            } else if let Some(v) = rest.strip_prefix("branch.ab ") {
                for part in v.split_whitespace() {
                    if let Some(n) = part.strip_prefix('+') {
                        info.ahead = n.parse().unwrap_or(0);
                    } else if let Some(n) = part.strip_prefix('-') {
                        info.behind = n.parse().unwrap_or(0);
                    }
                }
            }
            continue;
        }

        if let Some(rest) = token.strip_prefix("1 ") {
            // 1 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <path>
            let fields: Vec<&str> = rest.splitn(8, ' ').collect();
            if fields.len() < 8 {
                continue;
            }
            let xy = fields[0];
            let path = fields[7].to_string();
            if let Some(flags) = submodule_flags(fields[1]) {
                info.submodules.insert(path.clone(), flags);
            }
            let x = xy.chars().next().unwrap_or('.');
            let y = xy.chars().nth(1).unwrap_or('.');
            let staged = x != '.';
            let unstaged = y != '.';
            let status = if is_conflict(x, y) {
                FileStatus::Conflicted
            } else if y != '.' {
                FileStatus::from_char(y)
            } else {
                FileStatus::from_char(x)
            };
            info.files.push(ChangedFile {
                path,
                orig_path: None,
                status,
                staged,
                unstaged,
            });
        } else if let Some(rest) = token.strip_prefix("2 ") {
            // With -z: `2 <XY> ... <path>\0<origPath>\0`; the original path is
            // the next NUL-separated record and may contain tabs/newlines.
            let fields: Vec<&str> = rest.splitn(9, ' ').collect();
            if fields.len() < 9 {
                continue;
            }
            let xy = fields[0];
            let path = fields[8].to_string();
            if let Some(flags) = submodule_flags(fields[1]) {
                info.submodules.insert(path.clone(), flags);
            }
            let orig = if index < tokens.len() {
                let orig = tokens[index];
                index += 1;
                if orig.is_empty() {
                    None
                } else {
                    Some(orig.to_string())
                }
            } else {
                None
            };
            let x = xy.chars().next().unwrap_or('.');
            let y = xy.chars().nth(1).unwrap_or('.');
            let staged = x != '.';
            let unstaged = y != '.';
            let status = if is_conflict(x, y) {
                FileStatus::Conflicted
            } else if y == 'R' || x == 'R' {
                FileStatus::Renamed
            } else if y == 'C' || x == 'C' {
                FileStatus::Copied
            } else if y != '.' {
                FileStatus::from_char(y)
            } else {
                FileStatus::from_char(x)
            };
            info.files.push(ChangedFile {
                path,
                orig_path: orig,
                status,
                staged,
                unstaged,
            });
        } else if let Some(rest) = token.strip_prefix("u ") {
            // u <XY> <sub> <m1> <m2> <m3> <mW> <h1> <h2> <h3> <path>
            let fields: Vec<&str> = rest.splitn(10, ' ').collect();
            if fields.len() < 10 {
                continue;
            }
            let xy = fields[0];
            let x = xy.chars().next().unwrap_or('.');
            let y = xy.chars().nth(1).unwrap_or('.');
            info.files.push(ChangedFile {
                path: fields[9].to_string(),
                orig_path: None,
                status: FileStatus::Conflicted,
                staged: x != '.',
                unstaged: y != '.',
            });
        } else if let Some(rest) = token.strip_prefix("? ") {
            info.files.push(ChangedFile {
                path: rest.to_string(),
                orig_path: None,
                status: FileStatus::Untracked,
                staged: false,
                unstaged: true,
            });
        } else if token.starts_with("! ") {
            // Ignored entries are not shown.
        }
    }

    info.files.sort_by(|a, b| a.path.cmp(&b.path));
    info
}

fn is_conflict(x: char, y: char) -> bool {
    matches!((x, y), ('U', _) | (_, 'U') | ('A', 'A') | ('D', 'D'))
}

fn parse_refs(decoration: &str, local_branches: &HashSet<String>) -> Vec<RefLabel> {
    let mut refs = Vec::new();
    for token in decoration.split(',') {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        if let Some(branch) = token.strip_prefix("HEAD -> ") {
            refs.push(RefLabel {
                name: branch.to_string(),
                kind: RefKind::Branch,
                is_head: true,
            });
        } else if token == "HEAD" {
            refs.push(RefLabel {
                name: "HEAD".to_string(),
                kind: RefKind::Head,
                is_head: true,
            });
        } else if let Some(tag) = token.strip_prefix("tag: ") {
            refs.push(RefLabel {
                name: tag.to_string(),
                kind: RefKind::Tag,
                is_head: false,
            });
        } else if token.starts_with("refs/") {
            refs.push(RefLabel {
                name: token.to_string(),
                kind: RefKind::Other,
                is_head: false,
            });
        } else if local_branches.contains(token) {
            refs.push(RefLabel {
                name: token.to_string(),
                kind: RefKind::Branch,
                is_head: false,
            });
        } else if token.contains('/') {
            refs.push(RefLabel {
                name: token.to_string(),
                kind: RefKind::RemoteBranch,
                is_head: false,
            });
        } else {
            refs.push(RefLabel {
                name: token.to_string(),
                kind: RefKind::Other,
                is_head: false,
            });
        }
    }
    refs
}

const LOG_FORMAT: &str = "--pretty=format:%H%x1f%P%x1f%an%x1f%ae%x1f%at%x1f%s%x1f%D%x1e";

fn read_history(cwd: &Path) -> Result<String, String> {
    git_str(
        cwd,
        &[
            "--no-pager",
            "-c",
            "core.quotePath=false",
            "log",
            "--no-show-signature",
            "--branches",
            "--remotes",
            "--tags",
            "HEAD",
            "--date-order",
            "-n",
            "600",
            "--no-color",
            LOG_FORMAT,
        ],
    )
}

fn resolve_history(
    cwd: &Path,
    raw: Result<String, String>,
    unborn: bool,
    problems: &mut Vec<String>,
) -> Result<String, String> {
    let raw = match raw {
        Ok(raw) => raw,
        Err(_) if unborn => return Ok(String::new()),
        Err(err) => {
            // One broken ref fails the whole walk: show HEAD's history and
            // say what is missing.
            let head = git_str(
                cwd,
                &[
                    "--no-pager",
                    "log",
                    "--no-show-signature",
                    "HEAD",
                    "-n",
                    "600",
                    "--no-color",
                    LOG_FORMAT,
                ],
            )
            .map_err(|_| format!("Could not read the history: {err}"))?;
            let first = err.lines().next().unwrap_or("").trim();
            problems.push(format!(
                "only the current branch's history is shown ({first})"
            ));
            head
        }
    };

    Ok(raw)
}

// Only the log is cached. Rebuild decorations from live branches and never
// use cached status, selection or working-tree data for operations.
const MAX_HISTORY_BYTES: u64 = 4 * 1024 * 1024;

fn history_path(cwd: &Path) -> Option<PathBuf> {
    use sha2::{Digest, Sha256};
    let (dir, _) = crate::watcher::git_dirs(cwd)?;
    let mut key = Sha256::new();
    key.update(cwd.as_os_str().as_encoded_bytes());
    key.update([0]);
    key.update(dir.as_os_str().as_encoded_bytes());
    if let Ok(created) = dir.metadata().ok()?.created() {
        key.update(
            created
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_nanos()
                .to_le_bytes(),
        );
    }
    let name: String = key.finalize().iter().map(|b| format!("{b:02x}")).collect();
    #[cfg(not(test))]
    let base = crate::settings::cache_dir()?.join("history");
    // Unit tests use disposable repositories and must not populate the user's cache.
    #[cfg(test)]
    let base = dir.join("katana-test-history");
    Some(base.join(format!("{name}.log")))
}

const HISTORY_TTL: Duration = Duration::from_secs(30 * 24 * 60 * 60);

fn prune_history(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let (target, ttl) = match crate::settings::atomic_target(name) {
            Some(target) => (target, crate::settings::TEMP_TTL),
            None => (name, HISTORY_TTL),
        };
        let Some(key) = target.strip_suffix(".log") else {
            continue;
        };
        if key.len() == 64
            && key.bytes().all(|b| b.is_ascii_hexdigit())
            && let Ok(meta) = entry.metadata()
            && meta.is_file()
            && let Ok(modified) = meta.modified()
            && modified.elapsed().is_ok_and(|age| age >= ttl)
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn history_hash(raw: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    raw.hash(&mut hasher);
    hasher.finish()
}

/// The hash of each history cache file as this process last wrote or read
/// it, so refreshes rewrite it only when the history changed.
static WRITTEN: std::sync::LazyLock<std::sync::Mutex<HashMap<PathBuf, u64>>> =
    std::sync::LazyLock::new(Default::default);

fn last_written(path: &Path) -> Option<u64> {
    WRITTEN.lock().ok()?.get(path).copied()
}

fn remember_written(path: &Path, hash: u64) {
    if let Ok(mut written) = WRITTEN.lock() {
        written.insert(path.to_path_buf(), hash);
    }
}

fn forget_written(path: &Path) {
    if let Ok(mut written) = WRITTEN.lock() {
        written.remove(path);
    }
}

fn cached_history(path: &Path) -> Option<String> {
    let mut raw = String::new();
    let file = std::fs::File::open(path).ok()?;
    if file
        .metadata()
        .ok()?
        .modified()
        .ok()?
        .elapsed()
        .is_ok_and(|age| age >= HISTORY_TTL)
    {
        return None;
    }
    file.take(MAX_HISTORY_BYTES + 1)
        .read_to_string(&mut raw)
        .ok()?;
    if raw.len() as u64 > MAX_HISTORY_BYTES || !raw.ends_with('\x1e') {
        return None;
    }
    Some(raw)
}

fn preview_commits(raw: &str) -> Vec<Commit> {
    let mut commits = parse_log_records(raw, &HashSet::new());
    commits
        .retain(|c| matches!(c.id.len(), 40 | 64) && c.id.bytes().all(|b| b.is_ascii_hexdigit()));
    for commit in &mut commits {
        commit.refs.clear();
    }
    commits
}

fn parse_log_records(raw: &str, local_branches: &HashSet<String>) -> Vec<Commit> {
    let mut commits = Vec::new();
    for record in raw.split('\x1e') {
        let record = record.trim_matches(|c| c == '\n' || c == '\r');
        if record.is_empty() {
            continue;
        }
        let fields: Vec<&str> = record.split('\x1f').collect();
        if fields.len() < 7 {
            continue;
        }
        let id = fields[0].to_string();
        let short_id = id.chars().take(7).collect::<String>();
        let parents: Vec<String> = fields[1]
            .split_whitespace()
            .filter(|p| !p.is_empty())
            .map(|p| p.to_string())
            .collect();
        let timestamp: i64 = fields[4].parse().unwrap_or(0);
        let refs = parse_refs(fields[6], local_branches);
        commits.push(Commit {
            id,
            short_id,
            change_id: None,
            parents,
            author: fields[2].to_string(),
            author_email: fields[3].to_string(),
            date: format_unix_time(timestamp),
            summary: fields[5].to_string(),
            refs,
            is_working_copy: false,
            conflicted: false,
        });
    }
    commits
}

fn load_remotes(cwd: &Path) -> Vec<RemoteInfo> {
    let raw = git_str(cwd, &["remote", "-v"]).unwrap_or_default();
    parse_remotes(&raw)
}

fn parse_remotes(raw: &str) -> Vec<RemoteInfo> {
    let mut remotes: Vec<RemoteInfo> = Vec::new();
    for line in raw.lines() {
        // <name>\t<url> (fetch)  or  <name>\t<url> (push)
        let Some((name, rest)) = line.split_once('\t') else {
            continue;
        };
        let (url, kind) = match rest.rsplit_once(' ') {
            Some((url, kind)) => (url, kind),
            None => (rest, ""),
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let entry = match remotes.iter_mut().find(|r| r.name == name) {
            Some(entry) => entry,
            None => {
                remotes.push(RemoteInfo {
                    name: name.to_string(),
                    fetch_url: String::new(),
                    push_url: String::new(),
                });
                remotes.last_mut().expect("just pushed")
            }
        };
        if kind == "(fetch)" {
            entry.fetch_url = url.to_string();
        } else if kind == "(push)" {
            entry.push_url = url.to_string();
        }
    }
    for remote in &mut remotes {
        if remote.push_url.is_empty() {
            remote.push_url = remote.fetch_url.clone();
        }
    }
    remotes
}

/// Local and remote branches, and each local branch's upstream
/// (`origin/main`), when it has one.
fn load_branches(cwd: &Path) -> Result<(Vec<Branch>, HashMap<String, String>), String> {
    let mut branches = Vec::new();
    let mut upstreams = HashMap::new();
    let format = "%(refname:short)\t%(HEAD)\t%(objectname:short)\t%(subject)\t%(upstream:short)\t%(symref)\t%(refname)";
    {
        let raw = git_str(cwd, &["branch", &format!("--format={format}")])?;
        for line in raw.lines() {
            let fields: Vec<&str> = line.split('\t').collect();
            // A detached HEAD is listed as "(HEAD detached at ...)": no branch.
            if fields.len() < 4 || !fields.get(6).is_some_and(|r| r.starts_with("refs/heads/")) {
                continue;
            }
            if let Some(upstream) = fields.get(4).filter(|u| !u.is_empty()) {
                upstreams.insert(fields[0].to_string(), upstream.to_string());
            }
            branches.push(Branch {
                name: fields[0].to_string(),
                is_current: fields[1].trim() == "*",
                is_remote: false,
                target: fields[2].to_string(),
                summary: fields[3].to_string(),
                tracked: false,
                conflict: false,
            });
        }
    }
    {
        let raw = git_str(cwd, &["branch", "-r", &format!("--format={format}")])?;
        for line in raw.lines() {
            let fields: Vec<&str> = line.split('\t').collect();
            if fields.len() < 4 {
                continue;
            }
            let name = fields[0].to_string();
            // Symbolic remote HEAD refs (e.g. origin/HEAD) show up as the bare
            // remote name with %(refname:short); skip them via %(symref).
            let is_symref = fields.get(5).is_some_and(|s| !s.trim().is_empty());
            if name.ends_with("/HEAD") || is_symref {
                continue;
            }
            branches.push(Branch {
                name,
                is_current: false,
                is_remote: true,
                target: fields[2].to_string(),
                summary: fields[3].to_string(),
                tracked: true,
                conflict: false,
            });
        }
    }
    Ok((branches, upstreams))
}

fn load_tags(cwd: &Path) -> Result<Vec<String>, String> {
    let format = "%(refname:short)\t%(objectname:short)\t%(subject)";
    let raw = git_str(cwd, &["tag", "-l", &format!("--format={format}")])?;
    Ok(raw
        .lines()
        .filter_map(|line| line.split('\t').next().map(str::to_string))
        .filter(|s| !s.is_empty())
        .collect())
}

fn load_stashes(cwd: &Path) -> Result<Vec<Stash>, String> {
    let raw = git_str(cwd, &["stash", "list", "--format=%gd\t%H\t%s"])?;
    Ok(raw
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            let id = parts.next().unwrap_or("");
            let commit = parts.next().unwrap_or("");
            let message = parts.next().unwrap_or("");
            if id.is_empty() || commit.is_empty() {
                None
            } else {
                Some(Stash {
                    id: id.to_string(),
                    message: message.to_string(),
                    commit: commit.to_string(),
                })
            }
        })
        .collect())
}

/// The items of a list that loaded; for one that failed, none, and a note
/// in `problems`.
fn listed<T>(problems: &mut Vec<String>, what: &str, result: Result<Vec<T>, String>) -> Vec<T> {
    result.unwrap_or_else(|err| {
        let first = err.lines().next().unwrap_or("").trim().to_string();
        problems.push(format!("could not list {what}: {first}"));
        Vec::new()
    })
}

struct SnapshotData {
    raw: String,
    status: StatusInfo,
    in_progress: Option<InProgressKind>,
    branches: Vec<Branch>,
    tags: Vec<String>,
    stashes: Vec<Stash>,
    remotes: Vec<RemoteInfo>,
    problems: Vec<String>,
    /// Local branch -> its upstream (`origin/main`).
    upstreams: HashMap<String, String>,
}

fn read_cli(cwd: &Path, publish: &impl Fn(&str)) -> Result<SnapshotData, String> {
    // Start history immediately. Keep the other reads in three small groups
    // so opening several tabs does not spawn a process per field at once.
    let (raw, (status, in_progress), branches, (tags, stashes), remotes) =
        std::thread::scope(|scope| {
            let status = scope.spawn(|| (read_status(cwd), detect_in_progress(cwd)));
            let branches = scope.spawn(|| load_branches(cwd));
            let lists = scope.spawn(|| (load_tags(cwd), load_stashes(cwd)));
            let raw = read_history(cwd);
            if let Ok(log) = &raw {
                publish(log);
            }
            let remotes = load_remotes(cwd);
            (
                raw,
                status.join().unwrap(),
                branches.join().unwrap(),
                lists.join().unwrap(),
                remotes,
            )
        });
    let status = status?;
    // Lists that fail to load are reported in the status note, not shown
    // as empty without explanation.
    let mut problems: Vec<String> = Vec::new();
    let (branches, upstreams) = match branches {
        Ok(found) => found,
        Err(err) => {
            let first = err.lines().next().unwrap_or("").trim().to_string();
            problems.push(format!("could not list branches: {first}"));
            Default::default()
        }
    };
    let raw = resolve_history(cwd, raw, status.oid.is_none(), &mut problems)?;
    let tags = listed(&mut problems, "tags", tags);
    let stashes = listed(&mut problems, "stashes", stashes);
    Ok(SnapshotData {
        raw,
        status,
        in_progress,
        branches,
        tags,
        stashes,
        remotes,
        problems,
        upstreams,
    })
}

pub fn load(repo: &Repo) -> Result<RepoSnapshot, String> {
    load_with_preview(repo, None)
}

pub fn load_with_preview(
    repo: &Repo,
    preview: Option<futures::channel::mpsc::UnboundedSender<Vec<Commit>>>,
) -> Result<RepoSnapshot, String> {
    let cwd = &repo.path;
    let started = std::time::Instant::now();
    let spawned_before = processes_spawned();
    let first_rows = std::cell::Cell::new(None::<Duration>);
    let cache = history_path(cwd);
    let opening = preview.is_some();
    // Only opening shows the cached history; refreshes compare against the
    // hash of what was last written instead of reading the file again.
    let cached = if opening {
        cache.as_deref().and_then(cached_history)
    } else {
        None
    };
    if let (Some(tx), Some(raw)) = (&preview, &cached) {
        first_rows.set(Some(started.elapsed()));
        let _ = tx.unbounded_send(preview_commits(raw));
    }

    let publish = |raw: &str| {
        if let Some(tx) = &preview
            && cached.as_deref() != Some(raw)
        {
            if first_rows.get().is_none() {
                first_rows.set(Some(started.elapsed()));
            }
            let _ = tx.unbounded_send(preview_commits(raw));
        }
    };
    let mut via_detail = String::new();
    let via;
    let SnapshotData {
        raw,
        status,
        in_progress,
        branches,
        tags,
        stashes,
        remotes,
        problems,
        upstreams,
    } = {
        // In process first (no helper processes, which are slow to start on
        // Windows); the CLI covers what gix does not.
        match startup::read(cwd, &publish) {
            Ok(data) => {
                via = "gix";
                data
            }
            Err(err) => {
                via_detail = err.to_string();
                via = "git (cli)";
                read_cli(cwd, &publish)?
            }
        }
    };
    let local_branches: HashSet<String> = branches
        .iter()
        .filter(|b| !b.is_remote)
        .map(|b| b.name.clone())
        .collect();
    let commits = parse_log_records(&raw, &local_branches);
    if let Some(path) = cache {
        let hash = history_hash(&raw);
        if raw.is_empty() || raw.len() as u64 > MAX_HISTORY_BYTES {
            let _ = std::fs::remove_file(&path);
            forget_written(&path);
        } else if opening && cached.as_ref() == Some(&raw) {
            remember_written(&path, hash);
            if let Ok(file) = std::fs::File::options().write(true).open(&path) {
                let _ = file.set_modified(std::time::SystemTime::now());
            }
        } else if last_written(&path) != Some(hash)
            && crate::settings::write_atomic(&path, raw.as_bytes()).is_ok()
        {
            remember_written(&path, hash);
        }
        if opening && let Some(dir) = path.parent() {
            // Sweep once per app launch, after publishing the history preview.
            static PRUNE: std::sync::Once = std::sync::Once::new();
            PRUNE.call_once(|| prune_history(dir));
        }
    }
    if trace_loads() {
        let first = first_rows.get().map_or("-".to_string(), |t| {
            format!("{:.1} ms", t.as_secs_f64() * 1000.0)
        });
        let fallback = if via_detail.is_empty() {
            String::new()
        } else {
            format!(" (gix: {via_detail})")
        };
        eprintln!(
            "katana: load {} [{}]: first rows {first}, snapshot {:.1} ms via {via}{fallback}, {} helper processes",
            cwd.display(),
            if opening { "open" } else { "refresh" },
            started.elapsed().as_secs_f64() * 1000.0,
            processes_spawned() - spawned_before,
        );
    }
    let head_label = if status.detached {
        match &status.oid {
            Some(oid) => format!("detached @ {}", oid.chars().take(7).collect::<String>()),
            None => "(detached)".to_string(),
        }
    } else if !status.branch.is_empty() {
        status.branch.clone()
    } else if status.oid.is_none() {
        "(no commits yet)".to_string()
    } else {
        "(unknown)".to_string()
    };

    let conflicts = status
        .files
        .iter()
        .filter(|f| f.status == FileStatus::Conflicted)
        .count();
    let mut notes = Vec::new();
    if let Some(kind) = in_progress {
        notes.push(format!("{}: resolve and continue or abort", kind.label()));
    }
    if conflicts > 0 {
        notes.push(format!("{conflicts} conflicted file(s)"));
    }
    notes.extend(problems);
    let status_note = if notes.is_empty() {
        None
    } else {
        Some(notes.join("; "))
    };

    Ok(RepoSnapshot {
        head_label,
        head_id: status.oid,
        head_change_id: None,
        upstream: status.upstream,
        ahead: status.ahead,
        behind: status.behind,
        commits,
        files: status.files,
        branches,
        tags,
        stashes,
        submodules: submodules::load(cwd, &status.submodules),
        operations: Vec::new(),
        remotes,
        status_note,
        in_progress,
        staged_stats: Default::default(),
        unstaged_stats: Default::default(),
        upstreams,
    })
}

/// Per-path line counts of the index (`staged`) or working-tree changes.
pub fn diff_numstat(cwd: &Path, staged: bool) -> std::collections::HashMap<String, LineStats> {
    let mut args = vec!["--numstat", "-z", "--no-color"];
    if staged {
        args.insert(0, "--cached");
    }
    git_diff(cwd, &args)
        .map(|raw| parse_numstat_z(&String::from_utf8_lossy(&raw)))
        .unwrap_or_default()
}

/// Parse `git diff --numstat -z`: `added\tremoved\tpath\0`, or for renames
/// `added\tremoved\t\0old\0new\0`. Binary files report `-` counts.
fn parse_numstat_z(raw: &str) -> std::collections::HashMap<String, LineStats> {
    let mut stats = std::collections::HashMap::new();
    let mut fields = raw.split('\0');
    while let Some(record) = fields.next() {
        let mut parts = record.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let path = if path.is_empty() {
            // Rename: the old and new paths follow as separate fields.
            let _old = fields.next();
            match fields.next() {
                Some(new) => new.to_string(),
                None => continue,
            }
        } else {
            path.to_string()
        };
        stats.insert(
            path,
            LineStats {
                added: added.parse().ok(),
                removed: removed.parse().ok(),
            },
        );
    }
    stats
}

/// Run `git apply` on `patch`. The command runner gives commands no stdin,
/// so the patch goes through a temporary file, removed afterwards.
/// Apply a patch given as bytes (read by `git apply` from stdin, so no
/// temporary file and no re-encoding).
fn apply_patch(cwd: &Path, patch: &[u8], cached: bool, reverse: bool) -> Result<String, String> {
    let mut args = vec!["apply".to_string(), "--whitespace=nowarn".to_string()];
    if cached {
        args.push("--cached".to_string());
    }
    if reverse {
        args.push("--reverse".to_string());
    }
    command_output_with_input(cwd, "git", &args, patch)
}

pub fn commit_diff(repo: &Repo, commit: &Commit) -> Result<String, String> {
    git_str(
        &repo.path,
        &[
            "--no-pager",
            "-c",
            "core.quotePath=false",
            "show",
            "--no-show-signature",
            "--no-ext-diff",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--submodule=short",
            "--format=",
            "--patch",
            "--find-renames",
            "--no-color",
            &commit.id,
        ],
    )
}

/// The changes saved in a stash (`commit` is the stash's commit id, so a
/// shifted stash list cannot show the wrong one).
pub fn stash_diff(repo: &Repo, commit: &str) -> Result<String, String> {
    let base = [
        "-c",
        "core.quotePath=false",
        "stash",
        "show",
        "-p",
        "--no-color",
        "--no-ext-diff",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--submodule=short",
    ];
    let mut with_untracked: Vec<&str> = base.to_vec();
    with_untracked.extend(["--include-untracked", commit]);
    // --include-untracked needs git 2.32; fall back without it.
    git_str(&repo.path, &with_untracked).or_else(|_| {
        let mut plain: Vec<&str> = base.to_vec();
        plain.push(commit);
        git_str(&repo.path, &plain)
    })
}

pub fn commit_files(repo: &Repo, rev: &str) -> Result<Vec<String>, String> {
    let out = git_str(&repo.path, &["ls-tree", "-r", "--name-only", "-z", rev])?;
    Ok(out
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect())
}

pub fn file_at(repo: &Repo, rev: &str, path: &str) -> Result<FileContent, String> {
    let object = format!("{rev}:{path}");
    // Check the size first so huge blobs are never read.
    let size: u64 = git_str(&repo.path, &["cat-file", "-s", &object])?
        .trim()
        .parse()
        .map_err(|_| format!("could not read the size of {path}"))?;
    if size > MAX_VIEW_BYTES {
        return Ok(FileContent::TooLarge(size));
    }
    let content = git_str(&repo.path, &["cat-file", "blob", &object])?;
    Ok(classify(content.as_bytes()))
}

pub fn commit_message(repo: &Repo, commit: &Commit) -> Result<String, String> {
    // Leave transcoding and unsupported object formats to Git.
    if let Ok(db) = open_native(&repo.path)
        && let Ok(id) = gix::ObjectId::from_hex(commit.id.as_bytes())
        && let Ok(object) = db.find_commit(id)
        && let Ok(decoded) = object.decode()
        && decoded.encoding.is_none()
        && let Ok(message) = std::str::from_utf8(decoded.message)
    {
        return Ok(message.to_owned());
    }
    git_str(
        &repo.path,
        &[
            "--no-pager",
            "show",
            "-s",
            "--no-show-signature",
            "--format=%B",
            "--no-color",
            &commit.id,
        ],
    )
}

fn read_file_lossy(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.iter().take(8000).any(|b| *b == 0) {
        return Ok(String::new());
    }
    Ok(String::from_utf8_lossy(&bytes).to_string())
}

fn synthesize_new_file_diff(rel: &str, content: &str) -> String {
    let mut out = String::new();
    out.push_str(&format!("diff --git a/{rel} b/{rel}\n"));
    out.push_str("new file mode 100644\n");
    out.push_str("--- /dev/null\n");
    out.push_str(&format!("+++ b/{rel}\n"));
    if content.is_empty() {
        return out;
    }
    let line_count = content.lines().count();
    out.push_str(&format!("@@ -0,0 +1,{line_count} @@\n"));
    for line in content.lines() {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
    out
}

const MAX_UNTRACKED_DIFF_BYTES: u64 = 1_048_576;

/// Flags that keep diff output in the plain form Katana parses and applies,
/// whatever the user's config says (`diff.external`, `diff.noprefix`,
/// textconv drivers, `diff.mnemonicPrefix`). Diffs only shown (commits,
/// stashes) keep textconv but use the rest.
pub(crate) const PLAIN_DIFF_FLAGS: [&str; 5] = [
    "--no-ext-diff",
    "--no-textconv",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    // Submodules as `Subproject commit <id>` lines, whatever
    // `diff.submodule` says (git apply needs this form).
    "--submodule=short",
];

/// `git diff` for working-tree changes, as raw bytes (hunks of it are fed
/// back to `git apply`). Paths are literal, never globs.
fn git_diff(cwd: &Path, extra: &[&str]) -> Result<Vec<u8>, String> {
    let mut args: Vec<String> = vec![
        "--no-pager".to_string(),
        "--literal-pathspecs".to_string(),
        "-c".to_string(),
        "core.quotePath=false".to_string(),
        "diff".to_string(),
    ];
    args.extend(PLAIN_DIFF_FLAGS.iter().map(|s| s.to_string()));
    args.extend(extra.iter().map(|s| s.to_string()));
    command_output_bytes(cwd, "git", &args)
}

pub fn working_file_diff(repo: &Repo, file: &ChangedFile) -> Result<Vec<u8>, String> {
    let cwd = &repo.path;
    if file.status == FileStatus::Untracked && !file.staged {
        let full = cwd.join(&file.path);
        let len = std::fs::metadata(&full).map(|m| m.len()).unwrap_or(0);
        if len > MAX_UNTRACKED_DIFF_BYTES {
            // Emit a metadata notice (no hunk) so the UI does not render the
            // placeholder as added file content.
            return Ok(format!(
                "diff --git a/{0} b/{0}\nnew file mode 100644\n--- /dev/null\n+++ b/{0}\nFile too large to preview: {1} bytes (limit {2} bytes)\n",
                file.path, len, MAX_UNTRACKED_DIFF_BYTES
            )
            .into_bytes());
        }
        let content = read_file_lossy(&full)?;
        if content.is_empty() && len > 0 {
            return Ok(
                format!("diff --git a/{0} b/{0}\nBinary file {0}\n", file.path).into_bytes(),
            );
        }
        return Ok(synthesize_new_file_diff(&file.path, &content).into_bytes());
    }

    let path = file.path.as_str();
    if file.staged && !file.unstaged {
        return git_diff(cwd, &["--cached", "--patch", "--no-color", "--", path]);
    }
    if file.unstaged && !file.staged {
        return git_diff(cwd, &["--patch", "--no-color", "--", path]);
    }

    // Both staged and unstaged changes: diff against HEAD when possible.
    match git_diff(cwd, &["HEAD", "--patch", "--no-color", "--", path]) {
        Ok(text) => Ok(text),
        Err(_) => {
            let staged = git_diff(cwd, &["--cached", "--patch", "--no-color", "--", path])
                .unwrap_or_default();
            let working = git_diff(cwd, &["--patch", "--no-color", "--", path]).unwrap_or_default();
            let mut both = staged;
            both.push(b'\n');
            both.extend(working);
            Ok(both)
        }
    }
}

/// Run a git command on exact paths: `--` ends the options and
/// `--literal-pathspecs` stops `[id].tsx` or `*` from matching other files.
fn run_paths(cwd: &Path, prefix: &[&str], paths: &[String]) -> Result<String, String> {
    let mut args: Vec<String> = vec!["--literal-pathspecs".to_string()];
    args.extend(prefix.iter().map(|s| s.to_string()));
    args.push("--".to_string());
    args.extend(paths.iter().cloned());
    git_owned(cwd, &args)
}

pub fn blame(repo: &Repo, path: &str) -> Result<Vec<BlameLine>, String> {
    let raw = git_str(
        &repo.path,
        &[
            "--no-pager",
            "--literal-pathspecs",
            "-c",
            "core.quotePath=false",
            "blame",
            "--line-porcelain",
            "--",
            path,
        ],
    )?;
    Ok(parse_blame_porcelain(&raw))
}

fn parse_blame_porcelain(raw: &str) -> Vec<BlameLine> {
    let mut lines = Vec::new();
    let mut commit = String::new();
    let mut author = String::new();
    let mut timestamp: i64 = 0;
    let mut line_no: u32 = 0;

    for line in raw.lines() {
        if let Some(content) = line.strip_prefix('\t') {
            let uncommitted = commit.chars().all(|c| c == '0') && !commit.is_empty();
            lines.push(BlameLine {
                line_no,
                commit: if uncommitted {
                    "00000000".to_string()
                } else {
                    commit.chars().take(8).collect()
                },
                author: if uncommitted {
                    "Not Committed Yet".to_string()
                } else {
                    author.clone()
                },
                date: if uncommitted {
                    String::new()
                } else {
                    format_unix_time(timestamp)
                },
                content: content.to_string(),
                uncommitted,
            });
            continue;
        }
        let mut parts = line.split_whitespace();
        let first = parts.next().unwrap_or("");
        if (first.len() == 40 || first.len() == 64) && first.chars().all(|c| c.is_ascii_hexdigit())
        {
            commit = first.to_string();
            let _orig_line = parts.next();
            line_no = parts.next().and_then(|n| n.parse().ok()).unwrap_or(0);
            author.clear();
            timestamp = 0;
        } else if let Some(value) = line.strip_prefix("author ") {
            author = value.to_string();
        } else if let Some(value) = line.strip_prefix("author-time ") {
            timestamp = value.trim().parse().unwrap_or(0);
        }
    }
    lines
}

/// `text` as an extended regex matching it literally (for `-G`).
pub fn content_regex(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if "\\.^$|?*+()[]{}".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The commit a revision names (`rev` is checked not to be an option).
fn resolve_commit(cwd: &Path, rev: &str) -> Result<String, String> {
    git_str(
        cwd,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{commit}}"),
        ],
    )
    .map(|id| id.trim().to_string())
    .map_err(|_| format!("`{rev}` is not a commit"))
}

pub fn compare(
    repo: &Repo,
    spec: &CompareSpec,
    local_branches: &HashSet<String>,
) -> Result<Comparison, String> {
    let base_id = resolve_commit(&repo.path, &spec.base)?;
    let target_id = resolve_commit(&repo.path, &spec.target)?;
    let from_id = if spec.branch_point {
        git_str(&repo.path, &["merge-base", &base_id, &target_id])
            .map(|id| id.trim().to_string())
            .map_err(|_| {
                format!(
                    "`{}` and `{}` have no common ancestor",
                    spec.base, spec.target
                )
            })?
    } else {
        base_id.clone()
    };
    let range = format!("{base_id}..{target_id}");
    let raw = git_str(
        &repo.path,
        &[
            "--no-pager",
            "-c",
            "core.quotePath=false",
            "log",
            "--no-show-signature",
            "--date-order",
            "-n",
            "600",
            "--no-color",
            LOG_FORMAT,
            &range,
            "--",
        ],
    )?;
    let commits = parse_log_records(&raw, local_branches);
    let diff = git_str(
        &repo.path,
        &[
            "--no-pager",
            "-c",
            "core.quotePath=false",
            "diff",
            "--no-ext-diff",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--find-renames",
            "--no-color",
            &from_id,
            &target_id,
            "--",
        ],
    )?;
    Ok(Comparison {
        base_id,
        target_id,
        from_id,
        commits,
        diff,
    })
}

/// `git log` over everything shown in the history, filtered by `query`.
pub fn search_history(
    repo: &Repo,
    query: &HistoryQuery,
    local_branches: &HashSet<String>,
) -> Result<Vec<Commit>, String> {
    let mut args: Vec<String> = [
        "--no-pager",
        "--literal-pathspecs",
        "-c",
        "core.quotePath=false",
        "log",
        "--no-show-signature",
        "--branches",
        "--remotes",
        "--tags",
        "--date-order",
        "-n",
        "600",
        "--no-color",
        LOG_FORMAT,
        // Plain text, either case, every word.
        "--regexp-ignore-case",
        "--fixed-strings",
        "--all-match",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    // An unborn HEAD still leaves other branches to search.
    if has_head(&repo.path) {
        args.push("HEAD".to_string());
    }
    for word in &query.message {
        args.push(format!("--grep={word}"));
    }
    if let Some(author) = &query.author {
        args.push(format!("--author={author}"));
    }
    if let Some(content) = &query.content {
        // Any added or removed line with the text (-S would only see
        // changes in how often it occurs).
        args.push(format!("-G{}", content_regex(content)));
    }
    if let Some(path) = &query.path {
        args.push("--".to_string());
        args.push(path.clone());
    }
    let raw = git_owned(&repo.path, &args)?;
    Ok(parse_log_records(&raw, local_branches))
}

pub fn file_history(repo: &Repo, path: &str) -> Result<Vec<Commit>, String> {
    let raw = git_str(
        &repo.path,
        &[
            "--no-pager",
            "--literal-pathspecs",
            "-c",
            "core.quotePath=false",
            "log",
            "--no-show-signature",
            "--follow",
            "-n",
            "300",
            "--no-color",
            "--pretty=format:%H%x1f%P%x1f%an%x1f%ae%x1f%at%x1f%s%x1f%D%x1e",
            "--",
            path,
        ],
    )?;
    let locals: HashSet<String> = load_branches(&repo.path)
        .unwrap_or_default()
        .0
        .into_iter()
        .filter(|b| !b.is_remote)
        .map(|b| b.name)
        .collect();
    Ok(parse_log_records(&raw, &locals))
}

fn validate_remote_url(url: &str) -> Result<(), String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("Remote URL cannot be empty".to_string());
    }
    if url.starts_with('-') {
        return Err(format!("Invalid remote URL `{url}`"));
    }
    Ok(())
}

fn stash_hash_at(cwd: &Path, index: usize) -> Result<String, String> {
    let raw = git_str(cwd, &["stash", "list", "--format=%H"]).unwrap_or_default();
    raw.lines()
        .nth(index)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Stash #{index} not found"))
}

fn verify_stash(cwd: &Path, index: usize, expected: &Option<String>) -> Result<String, String> {
    let actual = stash_hash_at(cwd, index)?;
    if let Some(expected_id) = expected
        && expected_id != &actual
    {
        return Err(format!(
            "Stash #{index} changed since the list was loaded (expected {}, found {}); refresh and try again",
            &expected_id[..expected_id.len().min(8)],
            &actual[..actual.len().min(8)]
        ));
    }
    Ok(actual)
}

/// Whether `dir` is, or holds, another repository (a `.git` entry at any
/// depth), which deleting an untracked folder would destroy.
fn contains_repository(dir: &Path) -> bool {
    let mut stack = vec![dir.to_path_buf()];
    let mut seen = 0usize;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            // A huge tree: assume the worst rather than walk forever.
            if seen > 200_000 {
                return true;
            }
            if entry.file_name() == ".git" || entry.file_name() == ".jj" {
                return true;
            }
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(entry.path());
            }
        }
    }
    false
}

fn paths_with_orig(path: &str, orig_path: &Option<String>) -> Vec<String> {
    let mut paths = vec![path.to_string()];
    if let Some(orig) = orig_path
        && orig != path
        && !orig.is_empty()
    {
        paths.push(orig.clone());
    }
    paths
}

pub fn run_shared(repo: &Repo, op: &SharedOp) -> Result<String, String> {
    let cwd = &repo.path;
    match op {
        SharedOp::AddRemote { name, url } => {
            validate_remote_name(name)?;
            validate_remote_url(url)?;
            git_str(cwd, &["remote", "add", "--", name.trim(), url.trim()])
        }
        SharedOp::ResolveConflict { path, with } => resolve_conflict(cwd, path, with),
        SharedOp::RemoveRemote(name) => {
            validate_remote_name(name)?;
            git_str(cwd, &["remote", "remove", "--", name.trim()])
        }
        SharedOp::FetchRemote(name) => {
            validate_remote_name(name)?;
            git_combined(cwd, &["fetch", prune_flag(cwd), "--", name.trim()])
        }
        SharedOp::BranchAt { name, rev } => {
            validate_ref_name(name)?;
            validate_rev(rev)?;
            git_str(cwd, &["branch", name.trim(), rev.trim()])
        }
        SharedOp::CreateTag { name, rev } => {
            validate_ref_name(name)?;
            validate_rev(rev)?;
            git_str(cwd, &["tag", "--", name.trim(), rev.trim()])
        }
        SharedOp::DeleteTag(name) => {
            validate_ref_name(name)?;
            git_str(cwd, &["tag", "-d", "--", name.trim()])
        }
        SharedOp::CheckoutBranch(name) => {
            let name = name.trim();
            validate_ref_name(name)?;
            let local_ref = format!("refs/heads/{name}");
            if git_str(cwd, &["show-ref", "--verify", "--quiet", &local_ref]).is_ok() {
                return git_str(cwd, &["switch", name]);
            }
            let remote_ref = format!("refs/remotes/{name}");
            if git_str(cwd, &["show-ref", "--verify", "--quiet", &remote_ref]).is_ok() {
                // Create (or switch to) a local branch tracking this remote
                // branch instead of silently detaching HEAD.
                let local = name.split_once('/').map(|(_, b)| b).unwrap_or(name);
                validate_ref_name(local)?;
                let local_ref = format!("refs/heads/{local}");
                if git_str(cwd, &["show-ref", "--verify", "--quiet", &local_ref]).is_ok() {
                    let upstream =
                        git_str(cwd, &["for-each-ref", "--format=%(upstream)", &local_ref])
                            .unwrap_or_default()
                            .trim()
                            .to_string();
                    if upstream != remote_ref {
                        let upstream_label = if upstream.is_empty() {
                            "no upstream".to_string()
                        } else {
                            upstream.clone()
                        };
                        return Err(format!(
                            "Local branch `{local}` already exists ({upstream_label}); switch to it from the Branches list or rename it before tracking `{name}`"
                        ));
                    }
                    let out = git_str(cwd, &["switch", local])?;
                    let note = format!("Checked out local branch `{local}` tracking `{name}`");
                    return Ok(if out.trim().is_empty() {
                        note
                    } else {
                        // Toast summaries show the first line, so put the
                        // explicit tracking note before git's stderr output.
                        format!("{note}\n{out}")
                    });
                }
                let out = git_str(cwd, &["switch", "-c", local, "--track", name])?;
                let note = format!("Created local branch `{local}` tracking `{name}`");
                return Ok(if out.trim().is_empty() {
                    note
                } else {
                    format!("{note}\n{out}")
                });
            }
            // `git switch` refuses pathspecs and reports an error for unknown
            // refs, so there is no unsafe `checkout <path>` fallback.
            git_str(cwd, &["switch", name])
        }
        SharedOp::CheckoutDetached(rev) => {
            validate_rev(rev)?;
            git_str(cwd, &["checkout", "--detach", rev.trim()])
        }
    }
}

pub fn run_git_op(repo: &Repo, op: &GitOp) -> Result<String, String> {
    let cwd = &repo.path;
    match op {
        GitOp::Stage(paths) => {
            if paths.is_empty() {
                git_str(cwd, &["add", "-A"])
            } else {
                run_paths(cwd, &["add"], paths)
            }
        }
        GitOp::Unstage(paths) => {
            if paths.is_empty() {
                unstage_all(cwd)
            } else if has_head(cwd) {
                run_paths(cwd, &["restore", "--staged"], paths)
            } else {
                let mut args = vec![
                    "rm".to_string(),
                    "--cached".to_string(),
                    "-r".to_string(),
                    "--quiet".to_string(),
                    "--ignore-unmatch".to_string(),
                    "--".to_string(),
                ];
                args.extend(paths.iter().cloned());
                git_owned(cwd, &args)
            }
        }
        GitOp::StageAll => git_str(cwd, &["add", "-A"]),
        GitOp::UnstageAll => unstage_all(cwd),
        GitOp::DiscardFile {
            path,
            orig_path,
            untracked,
        } => {
            if *untracked {
                let full = cwd.join(path.trim_end_matches('/'));
                // symlink_metadata: a symlink (even a dangling one) is
                // removed itself, never followed.
                match std::fs::symlink_metadata(&full) {
                    Err(_) => {}
                    Ok(meta) if meta.is_dir() => {
                        if contains_repository(&full) {
                            return Err(format!(
                                "`{path}` contains a separate Git repository; delete it outside Katana if you really mean to"
                            ));
                        }
                        std::fs::remove_dir_all(&full)
                            .map_err(|e| format!("failed to remove {}: {e}", full.display()))?;
                    }
                    Ok(_) => std::fs::remove_file(&full)
                        .map_err(|e| format!("failed to remove {}: {e}", full.display()))?,
                }
                Ok(format!("Deleted untracked {path}"))
            } else {
                let paths = paths_with_orig(path, orig_path);
                if has_head(cwd) {
                    run_paths(cwd, &["restore", "--staged", "--worktree"], &paths)
                } else {
                    let _ = run_paths(
                        cwd,
                        &["rm", "--cached", "--quiet", "--ignore-unmatch"],
                        &paths,
                    );
                    for candidate in &paths {
                        let full = cwd.join(candidate);
                        if full.is_file() {
                            let _ = std::fs::remove_file(&full);
                        }
                    }
                    Ok(format!("Discarded changes in {path}"))
                }
            }
        }
        GitOp::Commit { message, amend } => {
            let mut args = vec!["commit".to_string(), "-m".to_string(), message.clone()];
            if *amend {
                args.push("--amend".to_string());
            }
            git_owned(cwd, &args)
        }
        GitOp::CreateBranch(name) => {
            validate_ref_name(name)?;
            git_str(cwd, &["switch", "-c", name.trim()])
        }
        GitOp::DeleteBranch(name) => {
            validate_ref_name(name)?;
            git_str(cwd, &["branch", "-D", "--", name.trim()])
        }
        GitOp::StashPush(message) => {
            if message.trim().is_empty() {
                git_str(cwd, &["stash", "push"])
            } else {
                git_str(cwd, &["stash", "push", "-m", message])
            }
        }
        GitOp::StashPop { index, id } => {
            let hash = verify_stash(cwd, *index, id)?;
            let apply = git_str(cwd, &["stash", "apply", &hash])?;
            // Re-verify before dropping in case the stash list changed while
            // applying.
            let current = stash_hash_at(cwd, *index)?;
            if current != hash {
                return Err(format!(
                    "Applied stash {hash}, but stash list changed before it could be dropped"
                ));
            }
            git_str(cwd, &["stash", "drop", &format!("stash@{{{index}}}")])?;
            Ok(apply)
        }
        GitOp::StashDrop { index, id } => {
            verify_stash(cwd, *index, id)?;
            git_str(cwd, &["stash", "drop", &format!("stash@{{{index}}}")])
        }
        GitOp::StashApply { index, id } => {
            let hash = verify_stash(cwd, *index, id)?;
            git_str(cwd, &["stash", "apply", &hash])
        }
        GitOp::StashClear => git_str(cwd, &["stash", "clear"]),
        GitOp::Fetch => git_combined(cwd, &["fetch", "--all", prune_flag(cwd)]),
        // With pull.rebase set, git rebases as configured; otherwise Pull
        // only fast-forwards.
        GitOp::Pull => {
            if config_flag(cwd, "pull.rebase").unwrap_or(false) {
                git_combined(cwd, &["pull"])
            } else {
                git_combined(cwd, &["pull", "--ff-only"])
            }
        }
        GitOp::PullFrom {
            remote,
            remote_branch,
            rebase,
            autostash,
        } => combined_output(
            cwd,
            "git",
            &pull_args(remote, remote_branch, *rebase, *autostash)?,
        ),
        GitOp::Push => git_combined(cwd, &["push"]),
        GitOp::RenameBranch { old, new } => {
            validate_ref_name(old)?;
            validate_ref_name(new)?;
            git_str(cwd, &["branch", "-m", old.trim(), new.trim()])
        }
        GitOp::SetUpstream { branch, upstream } => {
            validate_ref_name(branch)?;
            match upstream {
                Some(upstream) => {
                    validate_ref_name(upstream)?;
                    git_str(
                        cwd,
                        &[
                            "branch",
                            &format!("--set-upstream-to={}", upstream.trim()),
                            branch.trim(),
                        ],
                    )
                }
                None => git_str(cwd, &["branch", "--unset-upstream", branch.trim()]),
            }
        }
        GitOp::DeleteRemoteBranch { remote, branch } => {
            validate_remote_name(remote)?;
            validate_ref_name(branch)?;
            let (remote, branch) = (remote.trim(), branch.trim());
            let refspec = format!(":refs/heads/{branch}");
            // Already gone there (servers say so as an error, local remotes
            // as a warning): drop the stale local copy instead.
            let already_gone = |text: &str| {
                text.contains("remote ref does not exist") || text.contains("non-existent ref")
            };
            let out = match git_combined(cwd, &["push", remote, &refspec]) {
                Ok(out) if !already_gone(&out) => out,
                Ok(_) => {
                    let tracking = format!("refs/remotes/{remote}/{branch}");
                    let _ = git_str(cwd, &["update-ref", "-d", &tracking]);
                    return Ok(format!(
                        "`{branch}` was already gone on {remote}; removed the stale local copy"
                    ));
                }
                Err(err) if already_gone(&err) => {
                    let tracking = format!("refs/remotes/{remote}/{branch}");
                    git_str(cwd, &["update-ref", "-d", &tracking])?;
                    return Ok(format!(
                        "`{branch}` was already gone on {remote}; removed the stale local copy"
                    ));
                }
                Err(err) => return Err(err),
            };
            // The remote's HEAD may have pointed at it (its default branch):
            // a dangling symref would confuse later loads.
            let head = format!("refs/remotes/{remote}/HEAD");
            if git_str(cwd, &["symbolic-ref", "-q", &head])
                .is_ok_and(|target| target.trim() == format!("refs/remotes/{remote}/{branch}"))
            {
                let _ = git_str(cwd, &["remote", "set-head", remote, "-d"]);
            }
            Ok(out)
        }
        GitOp::PushTo {
            remote,
            local,
            remote_branch,
            force,
            lease,
            tags,
            set_upstream,
        } => {
            validate_remote_name(remote)?;
            validate_ref_name(local)?;
            validate_ref_name(remote_branch)?;
            let mut args = vec!["push".to_string()];
            if *force {
                match lease {
                    Some(expected) => {
                        if !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
                            return Err(format!("`{expected}` is not a commit id"));
                        }
                        args.push(format!(
                            "--force-with-lease=refs/heads/{}:{expected}",
                            remote_branch.trim()
                        ));
                    }
                    None => args.push("--force-with-lease".to_string()),
                }
                // Refuse if the remote has commits never integrated locally
                // (a background fetch alone does not make it safe).
                args.push("--force-if-includes".to_string());
            }
            if *tags {
                args.push("--follow-tags".to_string());
            }
            if *set_upstream {
                args.push("--set-upstream".to_string());
            }
            args.push(remote.trim().to_string());
            args.push(format!(
                "refs/heads/{}:refs/heads/{}",
                local.trim(),
                remote_branch.trim()
            ));
            combined_output(cwd, "git", &args)
        }
        GitOp::PushTags { remote, tag } => {
            validate_remote_name(remote)?;
            match tag {
                Some(tag) => {
                    validate_ref_name(tag)?;
                    let refspec = format!("refs/tags/{}", tag.trim());
                    git_combined(cwd, &["push", remote.trim(), &refspec])
                }
                None => git_combined(cwd, &["push", remote.trim(), "--tags"]),
            }
        }
        GitOp::PushSetUpstream {
            remote,
            local,
            remote_branch,
        } => {
            validate_remote_name(remote)?;
            validate_ref_name(local)?;
            validate_ref_name(remote_branch)?;
            let refspec = format!("refs/heads/{local}:refs/heads/{remote_branch}");
            git_combined(cwd, &["push", "--set-upstream", remote.trim(), &refspec])
        }
        GitOp::WriteCommitGraph => config::rebuild_commit_graph(repo),
        GitOp::ResetSubmodule(path) => {
            let paths = vec![path.clone()];
            if has_head(cwd) {
                run_paths(cwd, &["restore", "--staged"], &paths)?;
            }
            run_paths(cwd, &["submodule", "update", "--recursive"], &paths)
        }
        GitOp::SubmoduleUpdate { paths, init } => {
            // Checks out the recorded commits (cloning what is missing),
            // in nested submodules too.
            let mut args = vec!["submodule".to_string(), "update".to_string()];
            if *init {
                args.push("--init".to_string());
            }
            args.push("--recursive".to_string());
            args.push("--".to_string());
            args.extend(paths.iter().cloned());
            combined_output(cwd, "git", &args)
        }
        GitOp::PruneRemote(name) => {
            validate_remote_name(name)?;
            git_str(cwd, &["remote", "prune", "--", name.trim()])
        }
        GitOp::CherryPick(rev) => {
            validate_rev(rev)?;
            git_str(cwd, &["cherry-pick", rev.trim()])
        }
        GitOp::ApplyPatch {
            patch,
            cached,
            reverse,
        } => apply_patch(cwd, patch, *cached, *reverse),
        GitOp::Revert(rev) => {
            validate_rev(rev)?;
            git_str(cwd, &["revert", "--no-edit", rev.trim()])
        }
        GitOp::Reset { rev, mode } => {
            validate_rev(rev)?;
            match mode {
                ResetMode::Soft => git_str(cwd, &["reset", "--soft", rev.trim()]),
                ResetMode::Mixed => git_str(cwd, &["reset", "--mixed", rev.trim()]),
                ResetMode::Hard => git_str(cwd, &["reset", "--hard", rev.trim()]),
            }
        }
        GitOp::Merge(rev) => {
            validate_rev(rev)?;
            git_str(cwd, &["merge", "--no-edit", rev.trim()])
        }
        GitOp::Rebase(rev) => {
            validate_rev(rev)?;
            git_str(cwd, &["rebase", rev.trim()])
        }
        GitOp::InteractiveRebase {
            base,
            head,
            branch,
            steps,
        } => interactive_rebase(cwd, base.as_deref(), head, branch.as_deref(), steps),
        GitOp::ContinueOperation(kind) => match kind {
            InProgressKind::Merge => git_str(cwd, &["merge", "--continue"]),
            InProgressKind::Rebase => finish_rebase(cwd, git_str(cwd, &["rebase", "--continue"])),
            InProgressKind::CherryPick => git_str(cwd, &["cherry-pick", "--continue"]),
            InProgressKind::Revert => git_str(cwd, &["revert", "--continue"]),
            InProgressKind::Am => git_str(cwd, &["am", "--continue"]),
        },
        GitOp::AbortOperation(kind) => match kind {
            InProgressKind::Merge => git_str(cwd, &["merge", "--abort"]),
            InProgressKind::Rebase => finish_rebase(cwd, git_str(cwd, &["rebase", "--abort"])),
            InProgressKind::CherryPick => git_str(cwd, &["cherry-pick", "--abort"]),
            InProgressKind::Revert => git_str(cwd, &["revert", "--abort"]),
            InProgressKind::Am => git_str(cwd, &["am", "--abort"]),
        },
        GitOp::SkipOperation(kind) => match kind {
            InProgressKind::Rebase => finish_rebase(cwd, git_str(cwd, &["rebase", "--skip"])),
            InProgressKind::CherryPick => git_str(cwd, &["cherry-pick", "--skip"]),
            InProgressKind::Revert => git_str(cwd, &["revert", "--skip"]),
            InProgressKind::Am => git_str(cwd, &["am", "--skip"]),
            InProgressKind::Merge => {
                Err("Skip is not supported for a merge in progress".to_string())
            }
        },
    }
}

fn unstage_all(cwd: &Path) -> Result<String, String> {
    if has_head(cwd) {
        git_str(cwd, &["reset", "--quiet"])
    } else {
        git_str(
            cwd,
            &["rm", "--cached", "-r", "--quiet", "--ignore-unmatch", "."],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_rebase_todos() {
        let step = |id: &str, action, message: Option<&str>| RebaseStep {
            id: id.to_string(),
            action,
            message: message.map(str::to_string),
        };
        let steps = [
            step("aa", RebaseAction::Reword, Some("New")),
            step("bb", RebaseAction::Fixup, None),
            step("cc", RebaseAction::Drop, None),
        ];
        assert!(validate_rebase_steps(&steps, false).is_ok());
        let mut message_of = |id: &str| Ok(format!("msg {id}"));
        let mut copies = Vec::new();
        let mut copy = |id: &str, message: &str| {
            copies.push((id.to_string(), message.to_string()));
            Ok(format!("{id}-copy"))
        };
        let todo = rebase_todo(&steps, &mut message_of, &mut copy).unwrap();
        assert_eq!(todo_text(&todo), "pick aa-copy\nfixup bb\ndrop cc\n");
        assert_eq!(copies, [("aa".to_string(), "New".to_string())]);
        // Squashes end in a copy with the combined message.
        let steps = [
            step("aa", RebaseAction::Pick, None),
            step("bb", RebaseAction::Squash, None),
            step("xx", RebaseAction::Drop, None),
            step("cc", RebaseAction::Fixup, None),
            step("dd", RebaseAction::Pick, None),
        ];
        let mut copies = Vec::new();
        let mut copy = |id: &str, message: &str| {
            copies.push((id.to_string(), message.to_string()));
            Ok(format!("{id}-copy"))
        };
        let todo = rebase_todo(&steps, &mut message_of, &mut copy).unwrap();
        assert_eq!(
            todo_text(&todo),
            "pick aa\nfixup bb\nfixup -C cc-copy\npick dd\ndrop xx\n"
        );
        assert_eq!(copies, [("cc".to_string(), "msg aa\n\nmsg bb".to_string())]);
        assert!(validate_rebase_steps(&[step("aa", RebaseAction::Squash, None)], false).is_err());
        assert!(validate_rebase_steps(&[step("aa", RebaseAction::Drop, None)], true).is_err());
        assert!(validate_rebase_steps(&[step("aa", RebaseAction::Drop, None)], false).is_ok());
        assert!(
            validate_rebase_steps(
                &[
                    step("aa", RebaseAction::Drop, None),
                    step("bb", RebaseAction::Fixup, None)
                ],
                false
            )
            .is_err()
        );
        assert!(
            validate_rebase_steps(&[step("aa", RebaseAction::Reword, Some(" "))], false).is_err()
        );
        assert!(validate_rebase_steps(&[step("-x", RebaseAction::Pick, None)], false).is_err());
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
    }

    #[test]
    fn cleanup_only_removes_expired_history_files() {
        let dir = std::env::temp_dir().join(format!("katana-prune-{}", getrandom::u64().unwrap()));
        std::fs::create_dir(&dir).unwrap();
        let old = dir.join(format!("{}.log", "a".repeat(64)));
        let fresh = dir.join(format!("{}.log", "b".repeat(64)));
        let unrelated = dir.join("other.log");
        let orphan = fresh.with_added_extension("0123456789abcdef.tmp");
        let active = fresh.with_added_extension("abcdef0123456789.tmp");
        std::fs::write(&active, "writing").unwrap();
        for path in [&old, &unrelated, &fresh, &orphan] {
            std::fs::write(path, "record\x1e").unwrap();
            if path != &fresh {
                std::fs::File::options()
                    .write(true)
                    .open(path)
                    .unwrap()
                    .set_modified(
                        std::time::SystemTime::now() - HISTORY_TTL - Duration::from_secs(60),
                    )
                    .unwrap();
            }
        }
        assert!(cached_history(&old).is_none());
        prune_history(&dir);
        assert!(!old.exists());
        assert!(!orphan.exists());
        std::fs::remove_file(active).unwrap();
        assert!(cached_history(&fresh).is_some());
        std::fs::remove_file(unrelated).unwrap();
        std::fs::remove_file(fresh).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn preview_only_shows_valid_commit_ids_and_omits_unverified_refs() {
        let id = "a".repeat(40);
        let raw =
            format!("{id}\x1f\x1fAlice\x1fa@example.org\x1f123\x1fSubject\x1fHEAD -> main\x1e");
        let preview = preview_commits(&raw);
        assert_eq!(preview.len(), 1);
        assert_eq!(preview[0].summary, "Subject");
        assert!(preview[0].refs.is_empty());
        assert!(preview_commits(&raw.replace(&id, "--bad")).is_empty());
        assert!(parse_log_records(&raw, &HashSet::new())[0].refs[0].is_head);
    }

    #[test]
    fn parses_porcelain_v2_status_entries_and_branch_metadata() {
        // `git status --porcelain=v2 -z` separates every record (and the
        // original path of renames) with NUL bytes.
        let raw = [
            "# branch.oid 0123456789abcdef",
            "# branch.head main",
            "# branch.upstream origin/main",
            "# branch.ab +2 -3",
            "1 .M N... 100644 100644 100644 h1 h2 a.txt",
            "1 M. N... 100644 100644 100644 h1 h2 b.txt",
            "1 MM N... 100644 100644 100644 h1 h2 my file.txt",
            "2 R. N... 100644 100644 100644 h1 h2 R100 renamed.txt",
            "old.txt",
            "u UU N... 100644 100644 100644 100644 h1 h2 h3 conflicted.txt",
            "1 AA N... 100644 100644 100644 h1 h2 added-both.txt",
            "? untracked.txt",
            "! ignored.log",
            "",
        ]
        .join("\0");

        let info = parse_status(&raw);
        assert!(!info.detached);
        assert_eq!(info.branch, "main");
        assert_eq!(info.oid.as_deref(), Some("0123456789abcdef"));
        assert_eq!(info.upstream.as_deref(), Some("origin/main"));
        assert_eq!((info.ahead, info.behind), (2, 3));

        assert_eq!(info.files.len(), 7);
        let by_path = |path: &str| {
            info.files
                .iter()
                .find(|f| f.path == path)
                .unwrap_or_else(|| panic!("missing file {path}"))
        };

        let a = by_path("a.txt");
        assert_eq!(a.status, FileStatus::Modified);
        assert!(!a.staged && a.unstaged);

        let b = by_path("b.txt");
        assert_eq!(b.status, FileStatus::Modified);
        assert!(b.staged && !b.unstaged);

        // Paths with spaces must survive the field splitting intact.
        let spaced = by_path("my file.txt");
        assert!(spaced.staged && spaced.unstaged);
        assert_eq!(spaced.status, FileStatus::Modified);

        let renamed = by_path("renamed.txt");
        assert_eq!(renamed.status, FileStatus::Renamed);
        assert_eq!(renamed.orig_path.as_deref(), Some("old.txt"));
        assert!(renamed.staged && !renamed.unstaged);

        let conflicted = by_path("conflicted.txt");
        assert_eq!(conflicted.status, FileStatus::Conflicted);
        assert!(conflicted.staged && conflicted.unstaged);

        let added_both = by_path("added-both.txt");
        assert_eq!(added_both.status, FileStatus::Conflicted);

        let untracked = by_path("untracked.txt");
        assert_eq!(untracked.status, FileStatus::Untracked);
        assert!(!untracked.staged && untracked.unstaged);

        assert!(info.files.iter().all(|f| f.path != "ignored.log"));

        let paths: Vec<&str> = info.files.iter().map(|f| f.path.as_str()).collect();
        let mut sorted = paths.clone();
        sorted.sort();
        assert_eq!(paths, sorted);
    }

    #[test]
    fn parses_special_character_paths_without_c_quoting() {
        let raw = [
            "# branch.head main",
            "1 .M N... 100644 100644 100644 h1 h2 a\"b\\c.txt",
            "2 R. N... 100644 100644 100644 h1 h2 R100 new\ttab.txt",
            "old\tname.txt",
            "? question\"untracked",
            "",
        ]
        .join("\0");
        let info = parse_status(&raw);
        assert_eq!(info.files.len(), 3);
        let renamed = info
            .files
            .iter()
            .find(|f| f.status == FileStatus::Renamed)
            .expect("renamed file");
        assert_eq!(renamed.path, "new\ttab.txt");
        assert_eq!(renamed.orig_path.as_deref(), Some("old\tname.txt"));
        assert!(info.files.iter().any(|f| f.path == "a\"b\\c.txt"));
        assert!(info.files.iter().any(|f| f.path == "question\"untracked"));
    }

    #[test]
    fn parses_detached_and_unborn_branch_headers() {
        let detached = parse_status("# branch.oid deadbeef\0# branch.head (detached)\0");
        assert!(detached.detached);
        assert_eq!(detached.branch, "");
        assert_eq!(detached.oid.as_deref(), Some("deadbeef"));
        assert!(detached.files.is_empty());

        let unborn = parse_status("# branch.oid (initial)\0# branch.head main\0");
        assert!(!unborn.detached);
        assert_eq!(unborn.branch, "main");
        assert_eq!(unborn.oid, None);
    }

    #[test]
    fn parses_decorations_into_typed_refs() {
        let locals: HashSet<String> = ["main", "feature/x"]
            .into_iter()
            .map(str::to_string)
            .collect();
        let refs = parse_refs(
            "HEAD -> main, tag: v1.0, origin/main, feature/x, refs/notes/commits",
            &locals,
        );
        assert_eq!(refs.len(), 5);
        assert_eq!(
            (refs[0].name.as_str(), refs[0].kind, refs[0].is_head),
            ("main", RefKind::Branch, true)
        );
        assert_eq!(
            (refs[1].name.as_str(), refs[1].kind, refs[1].is_head),
            ("v1.0", RefKind::Tag, false)
        );
        assert_eq!(
            (refs[2].name.as_str(), refs[2].kind, refs[2].is_head),
            ("origin/main", RefKind::RemoteBranch, false)
        );
        // Local branches containing a slash must not be mistaken for remotes.
        assert_eq!(
            (refs[3].name.as_str(), refs[3].kind, refs[3].is_head),
            ("feature/x", RefKind::Branch, false)
        );
        assert_eq!(refs[4].kind, RefKind::Other);

        let detached = parse_refs("HEAD, tag: v2", &locals);
        assert_eq!(
            (
                detached[0].name.as_str(),
                detached[0].kind,
                detached[0].is_head
            ),
            ("HEAD", RefKind::Head, true)
        );
        assert!(parse_refs("", &locals).is_empty());
    }

    #[test]
    fn parses_sha256_blame_header() {
        let id = "0123456789abcdef".repeat(4);
        let raw = [
            format!("{id} 1 1 1"),
            "author Alice".to_string(),
            "author-time 1700000000".to_string(),
            "filename big.txt".to_string(),
            "\tcontent".to_string(),
        ]
        .join("\n");
        let lines = parse_blame_porcelain(&raw);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].commit, &id[..8]);
        assert_eq!(lines[0].content, "content");
        assert_eq!(lines[0].author, "Alice");
    }

    #[test]
    fn parses_remote_urls_and_push_url_overrides() {
        let raw = [
            "origin\thttps://example.com/repo.git (fetch)",
            "origin\thttps://example.com/repo.git (push)",
            "upstream\tgit@example.com:org/repo.git (fetch)",
            "upstream\tssh://git@example.com/org/repo.git (push)",
        ]
        .join("\n");
        let remotes = parse_remotes(&raw);
        assert_eq!(remotes.len(), 2);
        assert_eq!(remotes[0].name, "origin");
        assert_eq!(remotes[0].fetch_url, "https://example.com/repo.git");
        assert_eq!(remotes[0].push_url, "https://example.com/repo.git");
        assert_eq!(remotes[1].name, "upstream");
        assert_eq!(remotes[1].fetch_url, "git@example.com:org/repo.git");
        assert_eq!(remotes[1].push_url, "ssh://git@example.com/org/repo.git");

        // A fetch-only entry mirrors its URL as push URL.
        let single = parse_remotes("fork\thttps://example.com/fork.git (fetch)\n");
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].push_url, "https://example.com/fork.git");

        // URLs are kept as configured (they are used); display redacts.
        let secret = parse_remotes("private\thttps://user:token@example.com/private.git (fetch)\n");
        assert_eq!(
            secret[0].fetch_url,
            "https://user:token@example.com/private.git"
        );
        assert_eq!(
            secret[0].shown_fetch_url(),
            "https://user:***@example.com/private.git"
        );

        assert!(parse_remotes("").is_empty());
    }

    #[test]
    fn parses_numstat_including_renames_and_binaries() {
        let raw = concat!(
            "3\t1\tsrc/a.rs\0",
            "-\t-\tlogo.png\0",
            "2\t0\t\0old.rs\0new name.rs\0",
        );
        let stats = parse_numstat_z(raw);
        assert_eq!(
            stats["src/a.rs"],
            LineStats {
                added: Some(3),
                removed: Some(1)
            }
        );
        assert_eq!(stats["logo.png"], LineStats::default());
        assert_eq!(stats["new name.rs"].added, Some(2));
        assert_eq!(stats.len(), 3);
    }

    #[test]
    fn parses_blame_porcelain_entries() {
        let raw = [
            "0123456789abcdef0123456789abcdef01234567 1 2 1",
            "author Alice",
            "author-mail <alice@example.com>",
            "author-time 1700000000",
            "author-tz +0000",
            "committer Alice",
            "committer-time 1700000000",
            "summary base",
            "filename notes.txt",
            "\tfirst line",
            "0000000000000000000000000000000000000000 2 3 1",
            "author Not Committed Yet",
            "author-time 1700000100",
            "summary work in progress",
            "filename notes.txt",
            "\tsecond line",
        ]
        .join("\n");
        let lines = parse_blame_porcelain(&raw);
        assert_eq!(lines.len(), 2);

        let first = &lines[0];
        assert_eq!(first.line_no, 2);
        assert_eq!(first.commit, "01234567");
        assert_eq!(first.author, "Alice");
        assert_eq!(first.date, format_unix_time(1_700_000_000));
        assert_eq!(first.content, "first line");
        assert!(!first.uncommitted);

        let second = &lines[1];
        assert_eq!(second.line_no, 3);
        assert_eq!(second.commit, "00000000");
        assert_eq!(second.author, "Not Committed Yet");
        assert_eq!(second.date, "");
        assert_eq!(second.content, "second line");
        assert!(second.uncommitted);
    }
}
