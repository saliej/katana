//! In-process Git reads for a tab's initial snapshot. Unsupported repositories
//! use the same CLI loader as refreshes and post-operation snapshots.
use super::*;
use anyhow::{Result, bail, ensure};
use gix::{ObjectId, Repository, remote::Direction};
use std::fmt::Write as _;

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
    Ok(SnapshotData {
        raw,
        status,
        in_progress,
        branches,
        tags,
        remotes: remotes(&repo)?,
        stashes: stashes(&repo)?,
        problems: Vec::new(),
    })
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
            id = reference.peel_to_commit()?.id;
        } else if let Some(name) = full
            .strip_prefix("refs/heads/")
            .or_else(|| full.strip_prefix("refs/remotes/"))
        {
            let remote = full.starts_with("refs/remotes/");
            let current = head.referent_name() == Some(reference.name());
            let symbolic = reference.try_id().is_none();
            let commit = reference.peel_to_commit()?;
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

    let raw = walk_history(repo, tips, labels)
        .or_else(|_| read_history(cwd).map_err(anyhow::Error::msg))?;
    Ok((raw, branches, tags))
}

fn walk_history(
    repo: &Repository,
    tips: Vec<ObjectId>,
    mut labels: HashMap<ObjectId, Vec<String>>,
) -> Result<String> {
    // Without generation numbers Topo can walk every ancestor before
    // yielding a single row. Bound that work and let git log take over.
    let visited = std::cell::Cell::new(0usize);
    const MAX_VISITS: usize = 4096;
    let walk = gix::traverse::commit::topo::Builder::new(&repo.objects)
        .with_tips(tips)
        .with_commit_graph(repo.commit_graph_if_enabled()?)
        .with_predicate(|_| {
            visited.set(visited.get() + 1);
            visited.get() <= MAX_VISITS
        })
        .build()?;
    let mut raw = String::new();
    for info in walk.take(600) {
        ensure!(visited.get() <= MAX_VISITS, "unbounded history walk");
        let commit = repo.find_commit(info?.id)?;
        let author = commit.author()?;
        ensure!(
            commit.decode()?.encoding.is_none(),
            "encoded commit message"
        );
        let parents = commit
            .parent_ids()
            .map(|id| id.to_string())
            .collect::<Vec<_>>()
            .join(" ");
        let mut refs = labels.remove(&commit.id).unwrap_or_default();
        refs.reverse();
        if let Some(pos) = refs.iter().position(|name| name.starts_with("HEAD -> ")) {
            refs[..=pos].rotate_right(1);
        }
        if !raw.is_empty() {
            raw.push('\n');
        }
        write!(
            raw,
            "{}\x1f{}\x1f{}\x1f{}\x1f{}\x1f{}\x1f{}\x1e",
            commit.id,
            parents,
            author.name,
            author.email,
            author.time()?.seconds,
            commit.message()?.summary(),
            refs.join(", ")
        )?;
    }
    ensure!(visited.get() <= MAX_VISITS, "unbounded history walk");
    Ok(raw)
}

fn remotes(repo: &Repository) -> Result<Vec<RemoteInfo>> {
    repo.remote_names()
        .into_iter()
        .map(|name| {
            let remote = repo.find_remote(&name)?;
            let url = |dir| {
                remote
                    .urls(dir)
                    .last()
                    .map(|url| url.to_bstring().to_string())
                    .unwrap_or_default()
            };
            Ok(RemoteInfo {
                name: name.to_string(),
                fetch_url: url(Direction::Fetch),
                push_url: url(Direction::Push),
            })
        })
        .collect()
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
                message: commit.message()?.summary().to_string(),
            });
        }
    }
    Ok(out)
}

fn status(cwd: &Path) -> Result<StatusInfo> {
    let repo = open_native(cwd)?;
    ensure!(
        !cwd.join(".gitmodules").is_file() && !repo.index_or_empty()?.is_sparse(),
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
                (change.rela_path().to_string(), status, false)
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
}
