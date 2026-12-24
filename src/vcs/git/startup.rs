//! In-process Git reads for a tab's initial snapshot. Unsupported repositories
//! use the same CLI loader as refreshes and post-operation snapshots.
use super::*;
use anyhow::{Result, bail, ensure};
use gix::{ObjectId, Repository, remote::Direction};

pub(super) fn read(cwd: &Path, publish: &impl Fn(&str)) -> Result<SnapshotData> {
    let mut repo = open_native(cwd)?;
    repo.object_cache_size_if_unset(8 * 1024 * 1024);
    ensure!(!repo.is_shallow()?, "shallow boundary");
    let head = repo.head()?;
    let in_progress = in_progress_at(repo.git_dir());
    let (raw, branches, tags, status) = std::thread::scope(|scope| -> Result<_> {
        let status =
            scope.spawn(|| status(cwd).or_else(|_| read_status(cwd).map_err(anyhow::Error::msg)));
        let (raw, branches, tags) = history(&repo, &head, cwd)?;
        publish(&raw);
        let status = status
            .join()
            .map_err(|_| anyhow::anyhow!("status worker failed"))??;
        ensure!(
            status.oid == head.id().map(|id| id.to_string()),
            "HEAD changed during startup"
        );
        Ok((raw, branches, tags, status))
    })?;
    let upstreams = upstreams(&repo, &branches);
    Ok(SnapshotData {
        raw,
        status,
        in_progress,
        branches,
        tags,
        remotes: remotes(&repo)?,
        stashes: stashes(&repo)?,
        problems: Vec::new(),
        upstreams,
    })
}

/// Each local branch's upstream (as `git branch --format=%(upstream:short)`
/// gives it: `origin/main`, or the branch name for a local upstream).
fn upstreams(repo: &Repository, branches: &[Branch]) -> HashMap<String, String> {
    let config = repo.config_snapshot();
    branches
        .iter()
        .filter(|b| !b.is_remote)
        .filter_map(|b| {
            // A local upstream (`branch.<b>.remote = .`): gix resolves no
            // remote-tracking ref for it, git names the branch.
            if config
                .string(format!("branch.{}.remote", b.name).as_str())
                .is_some_and(|r| r.as_slice() == b".")
            {
                let merge = config.string(format!("branch.{}.merge", b.name).as_str())?;
                let merge = merge.to_string();
                return Some((
                    b.name.clone(),
                    merge
                        .strip_prefix("refs/heads/")
                        .unwrap_or(&merge)
                        .to_string(),
                ));
            }
            let full = gix::refs::FullName::try_from(format!("refs/heads/{}", b.name)).ok()?;
            let upstream = repo
                .branch_remote_tracking_ref_name(full.as_ref(), Direction::Fetch)?
                .ok()?;
            Some((b.name.clone(), upstream.shorten().to_string()))
        })
        .collect()
}

fn history(
    repo: &Repository,
    head: &gix::Head<'_>,
    cwd: &Path,
) -> Result<(String, Vec<Branch>, Vec<String>)> {
    let refs = repo.references()?;
    let mut branches = Vec::new();
    let mut tags = Vec::new();
    let mut labels: HashMap<ObjectId, Vec<String>> = HashMap::new();
    let mut tips = Vec::new();
    for item in refs.all()? {
        let mut reference = item?;
        let full = reference.name().as_bstr().to_string();
        let mut label;
        let id;
        if let Some(name) = full.strip_prefix("refs/tags/") {
            tags.push(name.to_owned());
            label = format!("tag: {name}");
            // Tags of trees or blobs are listed but, as in `git log --tags`,
            // are no history tips.
            let target = reference.peel_to_id()?.detach();
            if repo.find_header(target)?.kind() != gix::object::Kind::Commit {
                continue;
            }
            id = target;
        } else if let Some(name) = full
            .strip_prefix("refs/heads/")
            .or_else(|| full.strip_prefix("refs/remotes/"))
        {
            let remote = full.starts_with("refs/remotes/");
            let current = head.referent_name() == Some(reference.name());
            let symbolic = reference.try_id().is_none();
            // A remote's HEAD can be left pointing at a deleted branch: git
            // ignores it, so skip it rather than fail the whole load.
            let commit = match reference.peel_to_commit() {
                Ok(commit) => commit,
                Err(_) if remote && symbolic => continue,
                Err(err) => return Err(err.into()),
            };
            id = commit.id;
            label = name.to_owned();
            if current {
                label = format!("HEAD -> {name}");
            }
            if !(remote && (symbolic || name.ends_with("/HEAD"))) {
                branches.push(Branch {
                    name: name.to_owned(),
                    is_current: current,
                    is_remote: remote,
                    target: commit.id().shorten()?.to_string(),
                    summary: commit.message()?.summary().to_string(),
                    tracked: remote,
                    conflict: false,
                });
            }
        } else {
            ensure!(!full.starts_with("refs/replace/"), "replacement objects");
            continue;
        }
        tips.push(id);
        labels.entry(id).or_default().push(label);
    }
    if head.is_unborn() {
        return Ok((String::new(), branches, tags));
    }
    if head.is_detached() {
        let id = repo.head_commit()?.id;
        tips.push(id);
        labels.entry(id).or_default().push("HEAD".into());
    }

    let raw = match walk_history(repo, tips, labels) {
        Ok(raw) => raw,
        #[cfg(test)]
        Err(err) if STRICT.get() => return Err(err),
        Err(_) => read_history(cwd).map_err(anyhow::Error::msg)?,
    };
    Ok((raw, branches, tags))
}

#[cfg(test)]
thread_local! {
    /// Tests: fail instead of falling back to `git log`, to prove the
    /// native walk itself matches.
    static STRICT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Rows shown in the history (as `git log -n 600`).
const ROWS: usize = 600;
/// Commits collected before ordering: enough that the first `ROWS` of the
/// window match a walk of the whole history unless commit dates are skewed
/// (a child dated before its parent across the window's edge).
const WINDOW: usize = ROWS * 2;

/// What a history row needs from a commit.
struct Node {
    time: i64,
    parents: Vec<ObjectId>,
    row: String,
}

/// `git log --date-order -n 600` over `tips`, in process and in bounded
/// time. This is git's own algorithm (revision.c `limit_list`, commit.c
/// `sort_in_topological_order`) applied to the newest `WINDOW` commits:
///
/// 1. Collect commits newest first by committer date from the tips, in the
///    order git lists them; ties keep insertion order, as git's date-sorted
///    list and priority queue do.
/// 2. Emit them by committer date, a commit only once all of its children
///    in the window have been emitted.
///
/// No commit-graph is needed, and the walk never visits the whole history.
fn walk_history(
    repo: &Repository,
    tips: Vec<ObjectId>,
    mut labels: HashMap<ObjectId, Vec<String>>,
) -> Result<String> {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;

    let mut nodes: HashMap<ObjectId, Node> = HashMap::new();
    let load = |nodes: &mut HashMap<ObjectId, Node>, id: ObjectId| -> Result<i64> {
        if let Some(node) = nodes.get(&id) {
            return Ok(node.time);
        }
        let commit = repo.find_commit(id)?;
        let decoded = commit.decode()?;
        ensure!(decoded.encoding.is_none(), "encoded commit message");
        let parents: Vec<ObjectId> = decoded.parents().collect();
        let author = decoded.author()?;
        let time = decoded.committer()?.time()?.seconds;
        let row = format!(
            "{}\x1f{}\x1f{}\x1f{}\x1f{}\x1f{}\x1f",
            id,
            parents
                .iter()
                .map(|p| p.to_string())
                .collect::<Vec<_>>()
                .join(" "),
            author.name,
            author.email,
            author.time()?.seconds,
            subject(decoded.message),
        );
        nodes.insert(id, Node { time, parents, row });
        Ok(time)
    };

    // 1. The newest commits, by (committer date, insertion order).
    let mut queue = BinaryHeap::new();
    let mut seen = std::collections::HashSet::new();
    let mut counter = 0u64;
    for tip in tips {
        if seen.insert(tip) {
            queue.push((load(&mut nodes, tip)?, Reverse(counter), tip));
            counter += 1;
        }
    }
    let mut window: Vec<ObjectId> = Vec::new();
    while window.len() < WINDOW
        && let Some((_, _, id)) = queue.pop()
    {
        window.push(id);
        let parents = nodes[&id].parents.clone();
        for parent in parents {
            if seen.insert(parent) {
                queue.push((load(&mut nodes, parent)?, Reverse(counter), parent));
                counter += 1;
            }
        }
    }

    // 2. Topological order by date within the window.
    let in_window: std::collections::HashSet<ObjectId> = window.iter().copied().collect();
    let mut children: HashMap<ObjectId, usize> = HashMap::new();
    for id in &window {
        for parent in &nodes[id].parents {
            if in_window.contains(parent) {
                *children.entry(*parent).or_default() += 1;
            }
        }
    }
    let mut ready = BinaryHeap::new();
    let mut counter = 0u64;
    for id in &window {
        if !children.contains_key(id) {
            ready.push((nodes[id].time, Reverse(counter), *id));
            counter += 1;
        }
    }
    let mut raw = String::new();
    let mut emitted = 0;
    while emitted < ROWS
        && let Some((_, _, id)) = ready.pop()
    {
        let node = &nodes[&id];
        for parent in &node.parents {
            if let Some(count) = children.get_mut(parent) {
                *count -= 1;
                if *count == 0 {
                    ready.push((nodes[parent].time, Reverse(counter), *parent));
                    counter += 1;
                }
            }
        }
        let mut refs = labels.remove(&id).unwrap_or_default();
        refs.reverse();
        if let Some(pos) = refs.iter().position(|name| name.starts_with("HEAD -> ")) {
            refs[..=pos].rotate_right(1);
        }
        if !raw.is_empty() {
            raw.push('\n');
        }
        raw.push_str(&node.row);
        raw.push_str(&refs.join(", "));
        raw.push('\x1e');
        emitted += 1;
    }
    Ok(raw)
}

/// A commit's subject exactly as `git log --format=%s` prints it
/// (pretty.c `format_subject`): leading blank lines skipped, then the first
/// paragraph's lines joined with spaces, each without trailing whitespace
/// but with its leading whitespace kept.
fn subject(message: &[u8]) -> String {
    let mut out: Vec<u8> = Vec::new();
    let mut started = false;
    for line in message.split(|b| *b == b'\n') {
        let trimmed = line.trim_ascii_end();
        if trimmed.is_empty() {
            if started {
                break;
            }
            continue;
        }
        if started {
            out.push(b' ');
        }
        out.extend_from_slice(trimmed);
        started = true;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Remotes and their URLs exactly as configured (as `git remote -v` prints
/// them). gix's parsed URLs are not used: re-serializing changes them (it
/// lowercases hosts, which breaks case-sensitive ones such as `rad://`).
fn remotes(repo: &Repository) -> Result<Vec<RemoteInfo>> {
    let config = repo.config_snapshot();
    let file = config.plumbing();
    // `url.<base>.insteadOf` rewrites what git shows; let git apply them.
    ensure!(
        file.sections_by_name("url")
            .is_none_or(|mut s| s.next().is_none()),
        "URL rewriting (insteadOf) is configured"
    );
    let last = |key: String| {
        file.strings(key.as_str())
            .and_then(|values| values.last().map(|v| v.to_string()))
    };
    Ok(repo
        .remote_names()
        .into_iter()
        .filter_map(|name| {
            let fetch = last(format!("remote.{name}.url"))?;
            let push = last(format!("remote.{name}.pushurl")).unwrap_or_else(|| fetch.clone());
            Some(RemoteInfo {
                name: name.to_string(),
                fetch_url: fetch,
                push_url: push,
            })
        })
        .collect())
}

fn stashes(repo: &Repository) -> Result<Vec<Stash>> {
    let Some(stash) = repo.try_find_reference("refs/stash")? else {
        return Ok(Vec::new());
    };
    let mut log = stash.log_iter();
    let mut out = Vec::new();
    if let Some(entries) = log.rev()? {
        for (idx, entry) in entries.enumerate() {
            let commit = repo.find_commit(entry?.new_oid)?;
            out.push(Stash {
                id: format!("stash@{{{idx}}}"),
                commit: commit.id.to_string(),
                message: subject(commit.decode()?.message),
            });
        }
    }
    Ok(out)
}

fn status(cwd: &Path) -> Result<StatusInfo> {
    let repo = open_native(cwd)?;
    // Submodule entries need git's view of their working trees (the
    // S<c><m><u> state); an empty or stale `.gitmodules` alone does not.
    let index = repo.index_or_empty()?;
    ensure!(
        !index.is_sparse()
            && !index
                .entries()
                .iter()
                .any(|entry| entry.mode == gix::index::entry::Mode::COMMIT),
        "use porcelain for submodules and sparse indexes"
    );
    let head = repo.head()?;
    let branch = head
        .referent_name()
        .map(|n| n.shorten().to_string())
        .unwrap_or_default();
    let mut result = StatusInfo {
        branch,
        detached: head.is_detached(),
        oid: head.id().map(|id| id.to_string()),
        upstream: None,
        ahead: 0,
        behind: 0,
        files: Vec::new(),
        submodules: HashMap::new(),
    };
    if let Some(name) = head.referent_name()
        && let Some(upstream) = repo.branch_remote_tracking_ref_name(name, Direction::Fetch)
    {
        let upstream = upstream?;
        result.upstream = Some(upstream.shorten().to_string());
        if let Some(id) = head.id()
            && let Some(mut target) = repo.try_find_reference(upstream.as_bstr())?
        {
            let counts = repo.ahead_behind_counts(id, target.peel_to_id()?)?;
            result.ahead = counts.ahead.try_into()?;
            result.behind = counts.behind.try_into()?;
        }
    }
    if !result.branch.is_empty()
        && result.upstream.is_none()
        && repo
            .config_snapshot()
            .string(&format!("branch.{}.merge", result.branch))
            .is_some()
    {
        bail!("unresolved tracking branch");
    }
    result.files = files(&repo)?;
    Ok(result)
}

fn files(repo: &Repository) -> Result<Vec<ChangedFile>> {
    use gix::diff::index::Change;
    use gix::status::{Item, UntrackedFiles, index_worktree::iter::Summary};
    let iter = repo
        .status(gix::progress::Discard)?
        .untracked_files(UntrackedFiles::Files)
        .into_iter([])?;
    // Derive rename candidates from the index alone. A worktree deletion
    // may override the displayed status of a staged modification.
    let (mut added, mut deleted) = (false, false);
    let mut tracked = HashMap::new();
    let mut untracked = Vec::new();
    for item in iter {
        let (path, status, staged) = match item? {
            Item::TreeIndex(change) => {
                let status = match change {
                    Change::Addition { .. } => {
                        added = true;
                        FileStatus::Added
                    }
                    Change::Deletion { .. } => {
                        deleted = true;
                        FileStatus::Deleted
                    }
                    Change::Modification {
                        entry_mode,
                        previous_entry_mode,
                        ..
                    } if entry_mode == previous_entry_mode => FileStatus::Modified,
                    _ => bail!("use porcelain for rewrites or mode changes"),
                };
                (change.location().to_string(), status, true)
            }
            Item::IndexWorktree(change) => {
                let status = match change.summary() {
                    None => continue,
                    Some(Summary::Added) => FileStatus::Untracked,
                    Some(Summary::Removed) => FileStatus::Deleted,
                    Some(Summary::Modified) => FileStatus::Modified,
                    _ => bail!("use porcelain for complex worktree changes"),
                };
                let mut path = change.rela_path().to_string();
                // An untracked directory listed whole is a nested repository;
                // git names it `dir/`, which is how folders are told apart.
                if status == FileStatus::Untracked
                    && !path.ends_with('/')
                    && repo.workdir().is_some_and(|root| {
                        std::fs::symlink_metadata(root.join(&path)).is_ok_and(|m| m.is_dir())
                    })
                {
                    path.push('/');
                }
                (path, status, false)
            }
        };
        let file = ChangedFile {
            path: path.clone(),
            orig_path: None,
            status,
            staged,
            unstaged: !staged,
        };
        if status == FileStatus::Untracked {
            untracked.push(file);
        } else {
            let entry = tracked.entry(path).or_insert(file);
            entry.staged |= staged;
            if !staged {
                entry.unstaged = true;
                entry.status = status;
            }
        }
    }
    if added && deleted {
        bail!("use Git's configured rename detection");
    }
    let mut files: Vec<_> = tracked.into_values().chain(untracked).collect();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vcs::tests::{git_cmd, temp_dir};

    fn init(tag: &str) -> crate::vcs::tests::TempDir {
        let dir = temp_dir(tag);
        git(&dir, &["init", "-q", "-b", "main"]);
        git(&dir, &["config", "user.email", "test@example.com"]);
        git(&dir, &["config", "user.name", "Test User"]);
        dir
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = git_cmd(dir, args)
            .env("GIT_AUTHOR_DATE", "1700000000 +0000")
            .env("GIT_COMMITTER_DATE", "1700000000 +0000")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn native_date_order_matches_git_for_tied_diamond_merge() {
        let dir = init("diamond");
        let git = |args: &[&str]| git(&dir, args);
        git(&["commit", "--allow-empty", "-qm", "Base"]);
        git(&["branch", "side"]);
        git(&["commit", "--allow-empty", "-qm", "Left"]);
        git(&["switch", "-q", "side"]);
        git(&["commit", "--allow-empty", "-qm", "Right"]);
        git(&["switch", "-q", "main"]);
        git(&["merge", "-q", "--no-ff", "-m", "Merge", "side"]);
        git(&["branch", "-d", "side"]);
        let repo = open_native(&dir).unwrap();
        let native = walk_history(
            &repo,
            vec![repo.head_id().unwrap().detach()],
            HashMap::new(),
        )
        .unwrap();
        let summaries = |raw: &str| {
            parse_log_records(raw, &HashSet::new())
                .into_iter()
                .map(|c| c.summary)
                .collect::<Vec<_>>()
        };
        let expected = summaries(&read_history(&dir).unwrap());
        assert_eq!(expected.len(), 4);
        assert_eq!(summaries(&native), expected);
    }

    #[test]
    fn status_matches_porcelain_for_crlf_untracked_and_mixed_changes() {
        let dir = init("crlf");
        let git = |args: &[&str]| git(&dir, args);
        git(&["config", "core.autocrlf", "true"]);
        git(&["config", "status.showUntrackedFiles", "no"]);
        let file = dir.join("tracked.txt");
        std::fs::write(&file, b"one\r\ntwo\r\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "Initial"]);
        // Force a content comparison instead of a stat-cache hit.
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1500000000))
            .unwrap();
        assert!(status(&dir).unwrap().files.is_empty());
        std::fs::write(&file, b"changed\r\n").unwrap();
        std::fs::write(dir.join("new.txt"), b"added\r\n").unwrap();
        assert_eq!(
            status(&dir).unwrap().files,
            read_status(&dir).unwrap().files
        );
        git(&["add", "."]);
        std::fs::remove_file(&file).unwrap();
        assert_eq!(
            status(&dir).unwrap().files,
            read_status(&dir).unwrap().files
        );
    }

    #[test]
    fn native_startup_matches_git() {
        let dir = init("gix");
        let git = |args: &[&str]| git(&dir, args);
        let empty = read(&dir, &|_| {}).unwrap();
        assert!(empty.raw.is_empty());
        assert_eq!(empty.status.branch, "main");
        assert!(empty.status.oid.is_none());

        let file = dir.join("tracked.txt");
        std::fs::write(&file, "base\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "Base"]);
        git(&["tag", "-a", "v1", "-m", "Tag"]);
        git(&["remote", "add", "origin", "https://example.org/project.git"]);
        git(&[
            "remote",
            "set-url",
            "--push",
            "origin",
            "git@example.org:project.git",
        ]);
        git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        git(&["branch", "--set-upstream-to=origin/main"]);
        git(&["commit", "--allow-empty", "-qm", "Next"]);
        git(&["branch", "topic/test"]);
        git(&["tag", "v2"]);
        std::fs::write(&file, "stash\n").unwrap();
        git(&["stash", "push", "-qm", "Saved"]);
        std::fs::write(&file, "staged\n").unwrap();
        git(&["add", "."]);
        std::fs::write(&file, "both\n").unwrap();
        std::fs::create_dir(dir.join("folder")).unwrap();
        std::fs::write(dir.join("folder/new.txt"), "new\n").unwrap();

        let native = read(&dir, &|_| {}).unwrap();
        let cli = read_cli(&dir, &|_| {}).unwrap();
        let actual = status(&dir).unwrap();
        assert_eq!(actual.files, cli.status.files);
        assert_eq!(actual.upstream, cli.status.upstream);
        assert_eq!(actual.ahead, 1);
        assert_eq!(actual.behind, 0);
        assert_eq!(native.tags, cli.tags);
        assert_eq!(native.stashes[0].commit, cli.stashes[0].commit);
        assert_eq!(native.stashes[0].message, cli.stashes[0].message);
        assert_eq!(native.remotes[0].fetch_url, cli.remotes[0].fetch_url);
        assert_eq!(native.remotes[0].push_url, cli.remotes[0].push_url);
        assert_eq!(native.branches.len(), cli.branches.len());
        for (a, b) in native.branches.iter().zip(&cli.branches) {
            assert_eq!(a.name, b.name);
            assert_eq!(a.target, b.target);
            assert_eq!(a.is_current, b.is_current);
            assert_eq!(a.is_remote, b.is_remote);
        }
        assert_eq!(native.raw, cli.raw);
        git(&["switch", "--detach", "-q"]);
        let detached = read(&dir, &|_| {}).unwrap();
        assert!(detached.status.detached);
        assert_eq!(detached.raw, read_history(&dir).unwrap());

        // Restore identical content so Git recognizes a rename even for a one-line file.
        git(&["restore", "--staged", "--worktree", "tracked.txt"]);
        git(&["mv", "tracked.txt", "renamed.txt"]);
        let renamed = read(&dir, &|_| {}).unwrap();
        assert_eq!(renamed.status.files, read_status(&dir).unwrap().files);
        assert!(
            renamed
                .status
                .files
                .iter()
                .any(|f| f.orig_path.as_deref() == Some("tracked.txt"))
        );
    }

    /// Compare the in-process snapshot with the CLI one, field by field.
    fn assert_parity(dir: &Path) -> (Duration, Duration) {
        // The native walk and status on their own (no CLI fallback).
        STRICT.set(true);
        let started = std::time::Instant::now();
        let native = read(dir, &|_| {});
        let native_time = started.elapsed();
        STRICT.set(false);
        let native = native.unwrap_or_else(|e| panic!("{}: gix failed: {e}", dir.display()));
        // Submodules, sparse indexes, conflicts and renames use the CLI.
        let native_status = match status(dir) {
            Ok(status) => Some(status),
            Err(err) => {
                println!("{}: status uses git ({err})", dir.display());
                None
            }
        };
        let started = std::time::Instant::now();
        let cli = read_cli(dir, &|_| {}).unwrap();
        let cli_time = started.elapsed();
        let rows = |raw: &str| {
            raw.split('\x1e')
                .map(str::trim)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        let (native_rows, cli_rows) = (rows(&native.raw), rows(&cli.raw));
        assert_eq!(
            native_rows.len(),
            cli_rows.len(),
            "{}: row count",
            dir.display()
        );
        for (ix, (a, b)) in native_rows.iter().zip(&cli_rows).enumerate() {
            assert_eq!(a, b, "{}: history row {ix}", dir.display());
        }
        if let Some(native_status) = native_status {
            assert_eq!(
                native_status.files,
                cli.status.files,
                "{}: status",
                dir.display()
            );
        }
        assert_eq!(native.status.upstream, cli.status.upstream);
        assert_eq!(
            (native.status.ahead, native.status.behind),
            (cli.status.ahead, cli.status.behind)
        );
        assert_eq!(native.status.branch, cli.status.branch);
        assert_eq!(native.tags, cli.tags, "{}: tags", dir.display());
        assert_eq!(
            native.upstreams,
            cli.upstreams,
            "{}: upstreams",
            dir.display()
        );
        let names = |b: &[Branch]| {
            b.iter()
                .map(|b| (b.name.clone(), b.is_current, b.is_remote))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(&native.branches),
            names(&cli.branches),
            "{}: branches",
            dir.display()
        );
        let stashes = |s: &[Stash]| {
            s.iter()
                .map(|s| (s.id.clone(), s.commit.clone(), s.message.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(stashes(&native.stashes), stashes(&cli.stashes));
        let remotes = |r: &[RemoteInfo]| {
            r.iter()
                .map(|r| (r.name.clone(), r.fetch_url.clone(), r.push_url.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(remotes(&native.remotes), remotes(&cli.remotes));
        (native_time, cli_time)
    }

    #[test]
    fn date_order_matches_git_with_equal_timestamps_across_branches() {
        // A rebase or scripted import gives many commits the same date:
        // the order then rests on git's tie-breaking alone.
        let dir = init("ties");
        let git = |args: &[&str]| git(&dir, args);
        git(&["commit", "--allow-empty", "-qm", "Root"]);
        for branch in ["a", "b", "c"] {
            git(&["switch", "-q", "-c", branch, "main"]);
            for n in 0..4 {
                git(&["commit", "--allow-empty", "-qm", &format!("{branch}{n}")]);
            }
        }
        git(&["switch", "-q", "main"]);
        git(&["merge", "-q", "--no-ff", "-m", "Merge a", "a"]);
        git(&["merge", "-q", "--no-ff", "-m", "Merge c", "c"]);
        git(&["tag", "-a", "t1", "-m", "Tag", "b~2"]);
        // A tag of a tree is listed, but is no history tip.
        let tree = String::from_utf8(
            git_cmd(&dir, &["rev-parse", "HEAD^{tree}"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        git(&["tag", "tree-tag", tree.trim()]);
        assert_parity(&dir);
        git(&["switch", "--detach", "-q", "b~1"]);
        assert_parity(&dir);
    }

    #[test]
    fn history_is_bounded_past_the_window() {
        // More commits than the window: the first 600 still match git.
        let dir = init("long");
        let script = (0..1500)
            .map(|n| {
                let message = format!("{n}\n");
                format!(
                    "commit refs/heads/main\ncommitter T <t@x> {} +0000\ndata {}\n{message}",
                    1_600_000_000 + n,
                    message.len()
                )
            })
            .collect::<String>();
        let mut child = git_cmd(&dir, &["fast-import", "--quiet"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        use std::io::Write;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(script.as_bytes())
            .unwrap();
        assert!(child.wait().unwrap().success());
        git(&dir, &["reset", "-q", "--hard"]);
        assert_parity(&dir);
    }

    /// Real repositories: `KATANA_PARITY_REPOS=/a:/b cargo test --release
    /// parity_on_real_repositories -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn parity_on_real_repositories() {
        let list = std::env::var("KATANA_PARITY_REPOS").expect("KATANA_PARITY_REPOS");
        for dir in std::env::split_paths(&list) {
            let _ = assert_parity(&dir);
            let (native, cli) = assert_parity(&dir);
            println!("{}: gix {native:.1?}, cli {cli:.1?}", dir.display());
        }
    }

    #[test]
    fn subjects_follow_git_format_subject() {
        assert_eq!(subject(b" Update tests\n\nBody"), " Update tests");
        assert_eq!(subject(b"\n\n  \nFirst\nsecond  \n\nbody"), "First second");
        assert_eq!(subject(b"Trailing\t \r\n"), "Trailing");
        assert_eq!(subject(b""), "");
    }

    #[test]
    fn upstreams_match_git_for_local_upstreams_and_dangling_remote_heads() {
        let dir = init("upstreams");
        let git = |args: &[&str]| git(&dir, args);
        git(&["commit", "--allow-empty", "-qm", "Base"]);
        git(&["branch", "topic"]);
        // A local upstream (remote ".").
        git(&["branch", "--set-upstream-to=main", "topic"]);
        // A remote-tracking upstream, and a remote HEAD left dangling (its
        // branch deleted).
        git(&["remote", "add", "origin", "https://example.org/x.git"]);
        git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        git(&["config", "branch.main.remote", "origin"]);
        git(&["config", "branch.main.merge", "refs/heads/main"]);
        git(&[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/gone",
        ]);
        let native = read(&dir, &|_| {}).expect("a dangling remote HEAD does not fail the load");
        assert_eq!(
            native.upstreams.get("topic").map(String::as_str),
            Some("main")
        );
        assert_eq!(
            native.upstreams.get("main").map(String::as_str),
            Some("origin/main")
        );
        assert_parity(&dir);
    }
}
