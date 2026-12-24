//! Jujutsu backend: talks to the `jj` CLI.
use std::path::Path;

use super::*;
use crate::file_tree::{FileContent, classify};

fn jj_owned(cwd: &Path, args: &[String]) -> Result<String, String> {
    let mut full = Vec::with_capacity(args.len() + 1);
    full.push("--color=never".to_string());
    full.extend(args.iter().cloned());
    command_output(cwd, "jj", &full)
}

fn jj_str(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    jj_owned(cwd, &owned)
}

/// Read-only jj query that must not snapshot the working copy (avoids creating
/// extra operations or racing concurrent commands).
fn jj_read(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let mut owned: Vec<String> = vec!["--ignore-working-copy".to_string()];
    owned.extend(args.iter().map(|s| s.to_string()));
    jj_owned(cwd, &owned)
}

fn jj_combined(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let mut full = vec!["--color=never".to_string()];
    full.extend(args.iter().map(|s| s.to_string()));
    combined_output(cwd, "jj", &full)
}

const LOG_TEMPLATE: &str = concat!(
    r#"commit_id ++ "\x1f" ++ change_id.short() ++ "\x1f" ++ "#,
    r#"parents.map(|p| p.commit_id()).join(",") ++ "\x1f" ++ "#,
    r#"author.name() ++ "\x1f" ++ author.email() ++ "\x1f" ++ "#,
    r#"author.timestamp().format("%Y-%m-%d %H:%M") ++ "\x1f" ++ "#,
    r#"description.first_line() ++ "\x1f" ++ "#,
    // Remote bookmarks as `name@remote` (`b.name()` alone drops the remote).
    // Names jj must quote can contain `,` or `@`: \x1d separates refs, \x1c
    // a bookmark from its remote.
    r#"bookmarks.map(|b| if(b.remote(), b.name() ++ "\x1c" ++ b.remote(), b.name())).join("\x1d") ++ "\x1f" ++ "#,
    r#"tags.map(|t| t.name()).join("\x1d") ++ "\x1f" ++ "#,
    r#"if(conflict, "1", "0") ++ "\x1e""#,
);

const WORKING_COPY_TEMPLATE: &str = concat!(
    r#"commit_id ++ "\x1f" ++ change_id.short() ++ "\x1f" ++ "#,
    r#"if(conflict, "1", "0")"#,
);

struct WorkingCopyInfo {
    commit_id: String,
    change_id: String,
    conflicted: bool,
}

fn load_working_copy(cwd: &Path) -> Result<WorkingCopyInfo, String> {
    let raw = jj_str(
        cwd,
        &["log", "--no-graph", "-r", "@", "-T", WORKING_COPY_TEMPLATE],
    )?;
    let line = raw.trim();
    let fields: Vec<&str> = line.split('\x1f').collect();
    if fields.len() < 3 {
        return Err(format!("unexpected `jj log -r @` output: {line}"));
    }
    Ok(WorkingCopyInfo {
        commit_id: fields[0].trim().to_string(),
        change_id: fields[1].trim().to_string(),
        conflicted: fields[2].trim() == "1",
    })
}

fn is_zero_hash(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c == '0')
}

fn load_working_files(cwd: &Path, conflicted: bool) -> Result<Vec<ChangedFile>, String> {
    let raw = jj_read(cwd, &["diff", "-r", "@", "--summary"])?;
    let mut files = parse_summary(&raw);
    if conflicted {
        // Conflicted files, also those unchanged from the parents (the
        // conflict came with them).
        let raw = jj_read(
            cwd,
            &[
                "file",
                "list",
                "-r",
                "@",
                "-T",
                r#"if(conflict, path ++ "\n")"#,
            ],
        )?;
        for path in raw.lines().filter(|p| !p.is_empty()) {
            match files.iter_mut().find(|f| f.path == path) {
                Some(file) => file.status = FileStatus::Conflicted,
                None => files.push(ChangedFile {
                    path: path.to_string(),
                    orig_path: None,
                    status: FileStatus::Conflicted,
                    staged: false,
                    unstaged: true,
                }),
            }
        }
    }
    Ok(files)
}

fn parse_summary(raw: &str) -> Vec<ChangedFile> {
    let mut files = Vec::new();
    for line in raw.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            continue;
        }
        let mut chars = line.chars();
        let Some(code) = chars.next() else {
            continue;
        };
        let rest = line[code.len_utf8()..].trim_start();
        if rest.is_empty() {
            continue;
        }
        let status = match code {
            'A' => FileStatus::Added,
            'D' => FileStatus::Deleted,
            'R' => FileStatus::Renamed,
            'C' => FileStatus::Copied,
            'M' => FileStatus::Modified,
            _ => FileStatus::Modified,
        };
        let (path, orig_path) = if status == FileStatus::Renamed || status == FileStatus::Copied {
            split_jj_rename(rest).unwrap_or_else(|| (rest.to_string(), None))
        } else {
            (rest.to_string(), None)
        };
        files.push(ChangedFile {
            path,
            orig_path,
            status,
            staged: false,
            unstaged: true,
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    files
}

/// jj renders renames like `sub/{old.txt => new.txt}`. Expand the brace syntax.
fn split_jj_rename(rest: &str) -> Option<(String, Option<String>)> {
    let open = rest.find('{')?;
    let close_rel = rest[open..].find('}')?;
    let close = open + close_rel;
    let prefix = &rest[..open];
    let suffix = &rest[close + 1..];
    let inner = &rest[open + 1..close];
    let (old, new) = inner.split_once(" => ")?;
    // An empty side (`d/{x => }/f.txt`) leaves a doubled separator.
    let join = |middle: &str| {
        let joined = format!("{prefix}{}{suffix}", middle.trim()).replace("//", "/");
        joined.trim_start_matches('/').to_string()
    };
    Some((join(new), Some(join(old))))
}

fn load_commits(cwd: &Path, working_copy: &WorkingCopyInfo) -> Result<Vec<Commit>, String> {
    let raw = jj_read(cwd, &["log", "--no-graph", "-n", "600", "-T", LOG_TEMPLATE])?;
    Ok(parse_commits(&raw, working_copy))
}

fn parse_commits(raw: &str, working_copy: &WorkingCopyInfo) -> Vec<Commit> {
    let mut commits = Vec::new();
    for record in raw.split('\x1e') {
        let record = record.trim_matches(|c| c == '\n' || c == '\r');
        if record.is_empty() {
            continue;
        }
        let fields: Vec<&str> = record.split('\x1f').collect();
        if fields.len() < 10 {
            continue;
        }
        let id = fields[0].trim().to_string();
        if is_zero_hash(&id) {
            continue;
        }
        let short_id = id.chars().take(8).collect::<String>();
        let change_id = fields[1].trim().to_string();
        let parents: Vec<String> = fields[2]
            .split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty() && !is_zero_hash(p))
            .map(str::to_string)
            .collect();
        let mut refs = Vec::new();
        for entry in fields[7].split('\x1d').filter(|s| !s.trim().is_empty()) {
            let (name, kind) = match entry.split_once('\x1c') {
                // `@git` mirrors the colocated Git repository's own refs.
                Some((_, remote)) if jj_unquote(remote) == "git" => continue,
                Some((name, remote)) => (
                    format!("{}@{}", jj_unquote(name), jj_unquote(remote)),
                    RefKind::RemoteBranch,
                ),
                None => (jj_unquote(entry), RefKind::Bookmark),
            };
            refs.push(RefLabel {
                name,
                kind,
                is_head: false,
            });
        }
        for name in fields[8].split('\x1d').filter(|s| !s.trim().is_empty()) {
            refs.push(RefLabel {
                name: jj_unquote(name),
                kind: RefKind::Tag,
                is_head: false,
            });
        }
        commits.push(Commit {
            id: id.clone(),
            short_id,
            change_id: Some(change_id),
            parents,
            author: fields[3].trim().to_string(),
            author_email: fields[4].trim().to_string(),
            date: fields[5].trim().to_string(),
            summary: fields[6].trim().to_string(),
            refs,
            is_working_copy: id == working_copy.commit_id,
            conflicted: fields[9].trim() == "1",
        });
    }
    commits
}

const BOOKMARK_TEMPLATE: &str = concat!(
    r#"name ++ "\t" ++ "#,
    r#"if(normal_target, normal_target.commit_id().short(), "-") ++ "\t" ++ "#,
    r#"if(remote, "remote", "local") ++ "\t" ++ "#,
    r#"if(remote, remote, "") ++ "\t" ++ "#,
    r#"if(remote && tracked, "tracked", "") ++ "\t" ++ "#,
    r#"if(conflict, "conflict", "") ++ "\t" ++ "#,
    // Last: a summary may contain tabs.
    r#"if(normal_target, normal_target.description().first_line(), "") ++ "\n""#,
);

fn load_bookmarks(cwd: &Path, working_copy: &WorkingCopyInfo) -> Vec<Branch> {
    let raw = match jj_read(
        cwd,
        &["bookmark", "list", "--all-remotes", "-T", BOOKMARK_TEMPLATE],
    ) {
        Ok(raw) => raw,
        Err(_) => return Vec::new(),
    };
    let wc_short: String = working_copy.commit_id.chars().take(12).collect();
    let mut branches = Vec::new();
    for line in raw.lines() {
        let fields: Vec<&str> = line.splitn(7, '\t').collect();
        if fields.len() < 7 {
            continue;
        }
        // Printed quoted when jj needs quoting; `name@remote` is built here
        // from the plain parts.
        let local_name = jj_unquote(fields[0]);
        if local_name.is_empty() {
            continue;
        }
        let is_remote = fields[2].trim() == "remote";
        let remote_name = jj_unquote(fields[3]);
        let name = if is_remote {
            format!("{local_name}@{remote_name}")
        } else {
            local_name
        };
        // In colocated repositories jj exposes a synthetic `@git` remote for
        // the underlying Git refs; don't show those as duplicate bookmarks.
        if is_remote && remote_name == "git" {
            continue;
        }
        let target = fields[1].trim().to_string();
        let is_current =
            !is_remote && (target == wc_short || working_copy.commit_id.starts_with(&target));
        branches.push(Branch {
            name: name.to_string(),
            is_current,
            is_remote,
            target,
            summary: fields[6].trim().to_string(),
            tracked: fields[4] == "tracked",
            conflict: fields[5] == "conflict",
        });
    }
    branches
}

const TAG_TEMPLATE: &str = concat!(
    r#"name ++ "\t" ++ "#,
    r#"if(normal_target, normal_target.commit_id().short(), "-") ++ "\t" ++ "#,
    r#"if(normal_target, normal_target.description().first_line(), "") ++ "\n""#,
);

fn load_tags(cwd: &Path) -> Vec<String> {
    let raw = match jj_read(cwd, &["tag", "list", "-T", TAG_TEMPLATE]) {
        Ok(raw) => raw,
        Err(_) => return Vec::new(),
    };
    raw.lines()
        .filter_map(|line| {
            let name = jj_unquote(line.split('\t').next()?);
            if name.is_empty() { None } else { Some(name) }
        })
        .collect()
}

fn load_operations(cwd: &Path) -> Vec<OpEntry> {
    // The description last: it may contain tabs.
    let template =
        r#"id ++ "\t" ++ time.start().ago() ++ "\t" ++ description.first_line() ++ "\n""#;
    let raw = match jj_read(
        cwd,
        &["op", "log", "--no-graph", "-n", "40", "-T", template],
    ) {
        Ok(raw) => raw,
        Err(_) => return Vec::new(),
    };
    raw.lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, '\t');
            let id = fields.next().unwrap_or("").trim();
            let ago = fields.next().unwrap_or("").trim();
            let description = fields.next().unwrap_or("").trim();
            // The root operation (all zeros) is jj's empty starting point.
            if id.is_empty() || id.bytes().all(|b| b == b'0') {
                None
            } else {
                Some(OpEntry {
                    id: id.to_string(),
                    description: description.to_string(),
                    ago: ago.to_string(),
                })
            }
        })
        .collect()
}

fn load_remotes(cwd: &Path) -> Vec<RemoteInfo> {
    let raw = match jj_read(cwd, &["git", "remote", "list"]) {
        Ok(raw) => raw,
        Err(_) => return Vec::new(),
    };
    parse_remote_list(&raw)
}

fn parse_remote_list(raw: &str) -> Vec<RemoteInfo> {
    raw.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() {
                return None;
            }
            let (name, url) = line.split_once(' ')?;
            let url = url.trim().to_string();
            Some(RemoteInfo {
                name: name.trim().to_string(),
                fetch_url: url.clone(),
                push_url: url,
            })
        })
        .collect()
}

pub fn load(repo: &Repo) -> Result<RepoSnapshot, String> {
    let cwd = &repo.path;
    let working_copy = load_working_copy(cwd)?;
    let commits = load_commits(cwd, &working_copy)?;
    let files = load_working_files(cwd, working_copy.conflicted)?;
    let branches = load_bookmarks(cwd, &working_copy);
    let tags = load_tags(cwd);
    let operations = load_operations(cwd);
    let remotes = load_remotes(cwd);

    let wc_summary = commits
        .iter()
        .find(|c| c.is_working_copy)
        .map(|c| c.summary.clone())
        .unwrap_or_default();
    let head_label = if wc_summary.is_empty() {
        format!("@ {}", working_copy.change_id)
    } else {
        format!("@ {} · {}", working_copy.change_id, wc_summary)
    };

    let note = if working_copy.conflicted {
        Some("Working copy has conflicts".to_string())
    } else {
        let conflicted = commits.iter().filter(|c| c.conflicted).count();
        if conflicted > 0 {
            Some(if conflicted == 1 {
                "1 conflicted commit".to_string()
            } else {
                format!("{conflicted} conflicted commits")
            })
        } else {
            None
        }
    };

    Ok(RepoSnapshot {
        head_label,
        head_id: Some(working_copy.commit_id),
        head_change_id: Some(working_copy.change_id),
        upstream: None,
        ahead: 0,
        behind: 0,
        commits,
        files,
        branches,
        tags,
        stashes: Vec::new(),
        submodules: Vec::new(),
        operations,
        remotes,
        status_note: note,
        in_progress: None,
        staged_stats: Default::default(),
        unstaged_stats: Default::default(),
        upstreams: Default::default(),
    })
}

pub fn commit_diff(repo: &Repo, commit: &Commit) -> Result<String, String> {
    jj_read(&repo.path, &["diff", "-r", &commit.id, "--git"])
}

/// A fileset naming exactly `path` (jj parses path arguments as filesets).
fn exact_file(path: &str) -> String {
    format!(
        "root-file:\"{}\"",
        path.replace('\\', "\\\\").replace('"', "\\\"")
    )
}

/// A file a change touches, as one choice: a rename has two paths (it
/// must move as a whole, or it splits into a copy and a delete).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangedEntry {
    /// `path`, or `old -> new` for a rename.
    pub label: String,
    pub paths: Vec<String>,
}

/// The files a change touches (snapshotting first, so `@` is current).
pub fn changed_paths(repo: &Repo, rev: &str) -> Result<Vec<ChangedEntry>, String> {
    validate_rev(rev)?;
    let template = r#"self.diff().files().map(|f| f.source().path() ++ "\x1c" ++ f.target().path()).join("\x1d")"#;
    let out = jj_str(
        &repo.path,
        &["log", "--no-graph", "-r", rev.trim(), "-T", template],
    )?;
    Ok(out
        .trim_end_matches('\n')
        .split('\x1d')
        .filter(|e| !e.trim().is_empty())
        .map(|entry| {
            let (source, target) = entry.split_once('\x1c').unwrap_or((entry, entry));
            if source == target {
                ChangedEntry {
                    label: target.to_string(),
                    paths: vec![target.to_string()],
                }
            } else {
                ChangedEntry {
                    label: format!("{source} -> {target}"),
                    paths: vec![source.to_string(), target.to_string()],
                }
            }
        })
        .collect())
}

pub fn commit_files(repo: &Repo, rev: &str) -> Result<Vec<String>, String> {
    let out = jj_read(&repo.path, &["file", "list", "-r", rev])?;
    Ok(out
        .lines()
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect())
}

pub fn file_at(repo: &Repo, rev: &str, path: &str) -> Result<FileContent, String> {
    let content = jj_read(&repo.path, &["file", "show", "-r", rev, &exact_file(path)])?;
    Ok(classify(content.as_bytes()))
}

pub fn commit_message(repo: &Repo, commit: &Commit) -> Result<String, String> {
    jj_read(
        &repo.path,
        &["log", "-r", &commit.id, "--no-graph", "-T", "description"],
    )
}

pub fn working_file_diff(repo: &Repo, file: &ChangedFile) -> Result<String, String> {
    let fileset = exact_file(&file.path);
    jj_read(&repo.path, &["diff", "-r", "@", "--git", "--", &fileset])
        .or_else(|_| jj_read(&repo.path, &["diff", "--git", "--", &fileset]))
}

const ANNOTATE_TEMPLATE: &str = concat!(
    r#"commit.commit_id().short(8) ++ "\t" ++ "#,
    r#"commit.author().name() ++ "\t" ++ "#,
    r#"commit.author().timestamp().format("%Y-%m-%d %H:%M") ++ "\t" ++ "#,
    r#"line_number ++ "\t" ++ content"#,
);

pub fn blame(repo: &Repo, path: &str) -> Result<Vec<BlameLine>, String> {
    let raw = jj_read(
        &repo.path,
        &[
            "file",
            "annotate",
            "-r",
            "@",
            "-T",
            ANNOTATE_TEMPLATE,
            "--",
            path,
        ],
    )?;
    Ok(parse_annotate_output(&raw))
}

fn parse_annotate_output(raw: &str) -> Vec<BlameLine> {
    raw.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.splitn(5, '\t').collect();
            if fields.len() < 5 {
                return None;
            }
            let line_no = fields[3].trim().parse::<u32>().unwrap_or(0);
            let content = fields[4].trim_end_matches(['\r', '\n']).to_string();
            Some(BlameLine {
                line_no,
                commit: fields[0].trim().to_string(),
                author: fields[1].trim().to_string(),
                date: fields[2].trim().to_string(),
                content,
                uncommitted: false,
            })
        })
        .collect()
}

fn escape_revset_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn parse_single_bookmark_target(name: &str, raw: &str) -> Result<String, String> {
    let ids: Vec<&str> = raw
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    match ids.len() {
        0 => Err(format!("Bookmark `{name}` not found")),
        1 => Ok(ids[0].to_string()),
        count => Err(format!(
            "Bookmark `{name}` is conflicted or has {count} targets; resolve it before checking out"
        )),
    }
}

fn resolve_bookmark_target(cwd: &Path, name: &str, revset: &str) -> Result<String, String> {
    let raw = jj_read(
        cwd,
        &[
            "log",
            "--no-graph",
            "-r",
            revset,
            "-T",
            r#"commit_id ++ "\n""#,
        ],
    )?;
    parse_single_bookmark_target(name, &raw)
}

fn bookmark_revset(name: &str) -> String {
    if let Some((local, remote)) = name.rsplit_once('@')
        && !local.is_empty()
        && !remote.is_empty()
    {
        return format!(
            "remote_bookmarks(exact:\"{}\", exact:\"{}\")",
            escape_revset_string(local),
            escape_revset_string(remote)
        );
    }
    format!("bookmarks(exact:\"{}\")", escape_revset_string(name))
}

/// The jj revset for `query` (all parts must match).
pub fn search_revset(query: &HistoryQuery) -> String {
    let quote = |text: &str| format!("\"{}\"", escape_revset_string(text));
    let mut terms = Vec::new();
    for word in &query.message {
        terms.push(format!("description(substring-i:{})", quote(word)));
    }
    if let Some(author) = &query.author {
        terms.push(format!("author(substring-i:{})", quote(author)));
    }
    if let Some(path) = &query.path {
        // A directory matches the files under it.
        terms.push(format!("files(root:{})", quote(path)));
    }
    if let Some(content) = &query.content {
        terms.push(format!("diff_lines(substring-i:{})", quote(content)));
    }
    if terms.is_empty() {
        "none()".to_string()
    } else {
        terms.join(" & ")
    }
}

pub fn search_history(repo: &Repo, query: &HistoryQuery) -> Result<Vec<Commit>, String> {
    let working_copy = load_working_copy(&repo.path)?;
    let revset = search_revset(query);
    let raw = jj_read(
        &repo.path,
        &[
            "log",
            "--no-graph",
            "-n",
            "600",
            "-r",
            &revset,
            "-T",
            LOG_TEMPLATE,
        ],
    )?;
    Ok(parse_commits(&raw, &working_copy))
}

/// The single commit a revset names.
fn resolve_commit(cwd: &Path, rev: &str) -> Result<String, String> {
    let out = jj_read(
        cwd,
        &[
            "log",
            "--no-graph",
            "-n",
            "2",
            "-r",
            rev,
            "-T",
            r#"commit_id ++ "\n""#,
        ],
    )?;
    let ids: Vec<&str> = out.lines().filter(|l| !l.is_empty()).collect();
    match ids.as_slice() {
        [id] => Ok(id.to_string()),
        [] => Err(format!("`{rev}` names no revision")),
        _ => Err(format!("`{rev}` names more than one revision")),
    }
}

pub fn compare(repo: &Repo, spec: &CompareSpec) -> Result<Comparison, String> {
    let working_copy = load_working_copy(&repo.path)?;
    let base_id = resolve_commit(&repo.path, &spec.base)?;
    let target_id = resolve_commit(&repo.path, &spec.target)?;
    let from_id = if spec.branch_point {
        // Criss-cross merges have several fork points: take the newest.
        resolve_commit(
            &repo.path,
            &format!("latest(fork_point({base_id} | {target_id}))"),
        )
        .map_err(|_| {
            format!(
                "`{}` and `{}` have no common ancestor",
                spec.base, spec.target
            )
        })?
    } else {
        base_id.clone()
    };
    let raw = jj_read(
        &repo.path,
        &[
            "log",
            "--no-graph",
            "-n",
            "600",
            "-r",
            &format!("{base_id}..{target_id}"),
            "-T",
            LOG_TEMPLATE,
        ],
    )?;
    let commits = parse_commits(&raw, &working_copy);
    let diff = jj_read(
        &repo.path,
        &["diff", "--from", &from_id, "--to", &target_id, "--git"],
    )?;
    Ok(Comparison {
        base_id,
        target_id,
        from_id,
        commits,
        diff,
    })
}

pub fn file_history(repo: &Repo, path: &str) -> Result<Vec<Commit>, String> {
    let working_copy = load_working_copy(&repo.path)?;
    let revset = format!("files({})", exact_file(path));
    let raw = jj_read(
        &repo.path,
        &[
            "log",
            "--no-graph",
            "-n",
            "300",
            "-r",
            &revset,
            "-T",
            LOG_TEMPLATE,
        ],
    )?;
    Ok(parse_commits(&raw, &working_copy))
}

/// The remote jj pushes to: `git.push` if set, else `origin` if there is
/// one, else the only remote. None when that is ambiguous.
pub fn push_remote(repo: &Repo, remotes: &[String]) -> Option<String> {
    if let Ok(value) = jj_read(&repo.path, &["config", "get", "git.push"]) {
        let value = value.trim().to_string();
        if !value.is_empty() {
            return Some(value);
        }
    }
    if remotes.iter().any(|r| r == "origin") {
        return Some("origin".to_string());
    }
    match remotes {
        [only] => Some(only.clone()),
        _ => None,
    }
}

/// A jj string literal: bookmark names are parsed as revset symbols, so
/// names like `fix#12` or `a,b` (valid in Git) need quoting.
/// A name as jj's templates print it (quoted when it needs quoting, e.g.
/// `"fix#12"`), back to the plain name.
fn jj_unquote(text: &str) -> String {
    let text = text.trim();
    let Some(inner) = text
        .strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .filter(|_| text.len() >= 2)
    else {
        return text.to_string();
    };
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn jj_quote(name: &str) -> String {
    format!(
        "\"{}\"",
        name.trim().replace('\\', "\\\\").replace('"', "\\\"")
    )
}

/// A bookmark name jj takes literally: also free of the characters its
/// patterns use (`track` and `--bookmark` read patterns).
fn validate_bookmark_name(name: &str) -> Result<(), String> {
    validate_ref_name(name)?;
    if name.contains(['{', '}', '*', '?', '[', ']']) {
        return Err(format!(
            "Unsupported characters in bookmark `{}`",
            name.trim()
        ));
    }
    Ok(())
}

/// Whether `trunk()` resolves to the root commit (no remote main branch).
pub fn trunk_is_root(repo: &Repo) -> bool {
    jj_read(
        &repo.path,
        &[
            "log",
            "--no-graph",
            "-r",
            "trunk()",
            "-T",
            "commit_id ++ \"\\n\"",
        ],
    )
    .is_ok_and(|out| {
        let ids: Vec<&str> = out.lines().filter(|l| !l.is_empty()).collect();
        ids.is_empty() || ids.iter().all(|id| id.bytes().all(|b| b == b'0'))
    })
}

/// Conflicted bookmarks and changes (by change id), for spotting the ones
/// an operation introduced.
fn conflicted_names(cwd: &Path) -> Vec<String> {
    let mut names: Vec<String> = jj_read(
        cwd,
        &[
            "bookmark",
            "list",
            "--conflicted",
            "-T",
            "\"bookmark \" ++ name ++ \"\\n\"",
        ],
    )
    .unwrap_or_default()
    .lines()
    .map(str::to_string)
    .collect();
    names.extend(
        jj_read(
            cwd,
            &[
                "log",
                "--no-graph",
                "-r",
                "conflicts()",
                "-T",
                "\"change \" ++ change_id.short() ++ \"\\n\"",
            ],
        )
        .unwrap_or_default()
        .lines()
        .map(str::to_string),
    );
    names.sort();
    names.dedup();
    names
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

pub fn run_shared(repo: &Repo, op: &SharedOp) -> Result<String, String> {
    let cwd = &repo.path;
    match op {
        SharedOp::AddRemote { name, url } => {
            validate_remote_name(name)?;
            validate_remote_url(url)?;
            jj_str(cwd, &["git", "remote", "add", name.trim(), url.trim()])
        }
        SharedOp::ResolveConflict { path, with } => {
            let file = checked_conflict_path(cwd, path)?;
            match with {
                // jj sees the file without markers when it next snapshots.
                ResolveWith::Text(text) => {
                    write_resolved(&file, path, text)?;
                    jj_str(cwd, &["status"])
                }
                ResolveWith::Ours => jj_str(
                    cwd,
                    &["resolve", "--tool", ":ours", "--", &exact_file(path)],
                ),
                ResolveWith::Theirs => jj_str(
                    cwd,
                    &["resolve", "--tool", ":theirs", "--", &exact_file(path)],
                ),
            }
        }
        SharedOp::RemoveRemote(name) => {
            validate_remote_name(name)?;
            jj_str(cwd, &["git", "remote", "remove", name.trim()])
        }
        SharedOp::FetchRemote(name) => {
            validate_remote_name(name)?;
            jj_combined(cwd, &["git", "fetch", "--remote", name.trim()])
        }
        SharedOp::BranchAt { name, rev } => {
            validate_ref_name(name)?;
            validate_rev(rev)?;
            match jj_str(cwd, &["bookmark", "create", name.trim(), "-r", rev.trim()]) {
                Ok(out) => Ok(out),
                Err(_) => jj_str(cwd, &["bookmark", "set", name.trim(), "-r", rev.trim()]),
            }
        }
        SharedOp::CreateTag { name, rev } => {
            validate_ref_name(name)?;
            validate_rev(rev)?;
            jj_str(cwd, &["tag", "set", name.trim(), "-r", rev.trim()])
        }
        SharedOp::DeleteTag(name) => {
            validate_ref_name(name)?;
            jj_str(cwd, &["tag", "delete", name.trim()])
        }
        SharedOp::CheckoutBranch(name) => {
            // In jj, "checkout" means creating a new working-copy commit on
            // top of the bookmark; `jj edit` would amend the target commit.
            validate_rev(name)?;
            // Quote the bookmark name as an exact revset symbol so names with
            // revset operators (e.g. a trailing `-` or `|`) resolve literally.
            let revset = bookmark_revset(name.trim());
            // Conflicted bookmarks resolve to multiple targets; `jj new` would
            // silently create a merge, so require a single target.
            let target = resolve_bookmark_target(cwd, name.trim(), &revset)?;
            jj_str(cwd, &["new", &target])
        }
        SharedOp::CheckoutDetached(rev) => {
            validate_rev(rev)?;
            jj_str(cwd, &["edit", rev.trim()])
        }
    }
}

pub fn run_jj_op(repo: &Repo, op: &JjOp) -> Result<String, String> {
    let cwd = &repo.path;
    match op {
        JjOp::Rebase { mode, rev, onto } => {
            validate_rev(rev)?;
            validate_rev(onto)?;
            let out = jj_combined(
                cwd,
                &["rebase", mode.flag(), rev.trim(), "--onto", onto.trim()],
            )?;
            // jj records conflicts instead of stopping: say so up front
            // (the toast shows the first line).
            Ok(if out.contains("New conflicts appeared") {
                format!("Rebased, with new conflicts to resolve\n{out}")
            } else {
                out
            })
        }
        JjOp::Duplicate(rev) => {
            validate_rev(rev)?;
            jj_str(cwd, &["duplicate", rev.trim()])
        }
        JjOp::NewChild(rev) => {
            validate_rev(rev)?;
            jj_str(cwd, &["new", rev.trim()])
        }
        JjOp::Describe(message) => {
            if message.trim().is_empty() {
                return Err("Description cannot be empty".to_string());
            }
            // `--message=`: text starting with `-` is not an option.
            jj_str(cwd, &["describe", &format!("--message={message}")])
        }
        JjOp::DescribeRev { rev, message } => {
            validate_rev(rev)?;
            jj_str(
                cwd,
                &[
                    "describe",
                    "-r",
                    rev.trim(),
                    &format!("--message={message}"),
                ],
            )
        }
        JjOp::Commit(message) => {
            if message.trim().is_empty() {
                return Err("Commit message cannot be empty".to_string());
            }
            jj_str(cwd, &["commit", &format!("--message={message}")])
        }
        JjOp::New => jj_str(cwd, &["new"]),
        JjOp::Edit(rev) => {
            validate_rev(rev)?;
            jj_str(cwd, &["edit", rev.trim()])
        }
        JjOp::Abandon(rev) => {
            validate_rev(rev)?;
            jj_str(cwd, &["abandon", rev.trim()])
        }
        JjOp::Squash => jj_str(cwd, &["squash", "--use-destination-message"]),
        JjOp::Undo => jj_str(cwd, &["undo"]),
        JjOp::RestoreFiles(paths) => {
            let mut args = vec!["restore".to_string(), "--".to_string()];
            args.extend(paths.iter().map(|p| exact_file(p)));
            jj_owned(cwd, &args)
        }
        JjOp::BookmarkCreate { name, rev } => {
            validate_ref_name(name)?;
            let rev = if rev.trim().is_empty() {
                "@"
            } else {
                validate_rev(rev)?;
                rev.trim()
            };
            match jj_str(cwd, &["bookmark", "create", name.trim(), "-r", rev]) {
                Ok(out) => Ok(out),
                Err(_) => jj_str(cwd, &["bookmark", "set", name.trim(), "-r", rev]),
            }
        }
        JjOp::BookmarkDelete(name) => {
            validate_ref_name(name)?;
            jj_str(cwd, &["bookmark", "delete", name.trim()])
        }
        JjOp::BookmarkSet { name, rev } => {
            validate_bookmark_name(name)?;
            validate_rev(rev)?;
            jj_combined(cwd, &["bookmark", "set", &jj_quote(name), "-r", rev.trim()])
        }
        JjOp::BookmarkRename { old, new } => {
            validate_bookmark_name(old)?;
            validate_bookmark_name(new)?;
            let out = jj_combined(cwd, &["bookmark", "rename", &jj_quote(old), &jj_quote(new)])?;
            Ok(if out.contains("were not renamed") {
                format!(
                    "Renamed the local bookmark; on the remote it keeps its old name (push the new one, and the old one's deletion, to rename it there)\n{out}"
                )
            } else {
                out
            })
        }
        JjOp::BookmarkTrack(remote_bookmark) | JjOp::BookmarkUntrack(remote_bookmark) => {
            let (name, remote) = remote_bookmark
                .rsplit_once('@')
                .ok_or_else(|| format!("`{remote_bookmark}` is not a remote bookmark"))?;
            validate_bookmark_name(name)?;
            validate_remote_name(remote)?;
            let verb = if matches!(op, JjOp::BookmarkTrack(_)) {
                "track"
            } else {
                "untrack"
            };
            jj_combined(
                cwd,
                &["bookmark", verb, &format!("{}@{remote}", jj_quote(name))],
            )
        }
        JjOp::GitFetch => jj_combined(cwd, &["git", "fetch"]),
        JjOp::OpRestore(id) | JjOp::OpRevert(id) => {
            if id.is_empty() || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(format!("`{id}` is not an operation id"));
            }
            let verb = if matches!(op, JjOp::OpRestore(_)) {
                "restore"
            } else {
                "revert"
            };
            // jj completes even when this leaves conflicts (a bookmark moved
            // since, say) and does not mention them: compare before and after.
            let before = conflicted_names(cwd);
            let out = jj_combined(cwd, &["op", verb, id])?;
            let new: Vec<String> = conflicted_names(cwd)
                .into_iter()
                .filter(|name| !before.contains(name))
                .collect();
            Ok(if new.is_empty() {
                out
            } else {
                format!(
                    "Done, but this left conflicts in: {}\n{out}",
                    new.join(", ")
                )
            })
        }
        JjOp::SquashInto { from, into, paths } => {
            validate_rev(from)?;
            let mut args: Vec<String> = vec!["squash".to_string()];
            match into {
                Some(into) => {
                    validate_rev(into)?;
                    args.extend([
                        "--from".into(),
                        from.trim().into(),
                        "--into".into(),
                        into.trim().into(),
                    ]);
                }
                None => args.extend(["-r".into(), from.trim().into()]),
            }
            if !paths.is_empty() {
                args.push("--".to_string());
                args.extend(paths.iter().map(|p| exact_file(p)));
            }
            let mut full = vec!["--color=never".to_string()];
            full.extend(args);
            combined_output(cwd, "jj", &full)
        }
        JjOp::Split {
            rev,
            message,
            paths,
        } => {
            validate_rev(rev)?;
            if paths.is_empty() {
                return Err("Choose the files to split off".to_string());
            }
            if message.trim().is_empty() {
                return Err("Describe the part split off".to_string());
            }
            // The list may be stale (the working copy changed since the
            // dialog opened): splitting paths the change no longer touches
            // would make an empty change.
            let current: Vec<String> = changed_paths(repo, rev)?
                .into_iter()
                .flat_map(|entry| entry.paths)
                .collect();
            if !paths.iter().any(|p| current.contains(p)) {
                return Err("Those files are no longer changed there: open Split again".to_string());
            }
            let mut args: Vec<String> = vec![
                "--color=never".to_string(),
                "split".to_string(),
                "-r".to_string(),
                rev.trim().to_string(),
                format!("--message={}", message.trim_end()),
                "--".to_string(),
            ];
            args.extend(paths.iter().map(|p| exact_file(p)));
            combined_output(cwd, "jj", &args)
        }
        JjOp::Absorb(from) => {
            validate_rev(from)?;
            jj_combined(cwd, &["absorb", "--from", from.trim()])
        }
        JjOp::GitPush => jj_combined(cwd, &["git", "push"]),
        JjOp::PushBookmark {
            name,
            remote,
            track,
            and_tracked,
        } => {
            let name = name.trim();
            validate_ref_name(name)?;
            // jj reads these arguments as patterns: keep them literal.
            if name.contains(['{', '}', '*', '?', '[', ']']) {
                return Err(format!("Cannot push `{name}`: unsupported characters"));
            }
            let mut out = Vec::new();
            if *track {
                let remote = remote.as_deref().ok_or("No remote to track")?;
                validate_remote_name(remote)?;
                out.push(jj_combined(
                    cwd,
                    &["bookmark", "track", &format!("{}@{remote}", jj_quote(name))],
                )?);
            }
            let pattern = format!("exact:{}", jj_quote(name));
            let mut args = vec!["git", "push", "--bookmark", pattern.as_str()];
            let mut tracked = vec!["git", "push"];
            if let Some(remote) = remote {
                validate_remote_name(remote)?;
                args.extend(["--remote", remote.trim()]);
                tracked.extend(["--remote", remote.trim()]);
            }
            out.push(jj_combined(cwd, &args)?);
            // `--bookmark` cannot be combined with `--tracked`: push the
            // others separately. The bookmark is pushed either way, so a
            // failure here is reported, not raised.
            if *and_tracked {
                match jj_combined(cwd, &tracked) {
                    Ok(rest) => out.push(rest),
                    Err(err) => out.push(format!("Other tracked bookmarks were not pushed: {err}")),
                }
            }
            Ok(out.join("\n").trim().to_string())
        }
        JjOp::PushChange { rev, remote } => {
            validate_rev(rev)?;
            let mut args = vec!["git", "push", "--change", rev.trim()];
            if let Some(remote) = remote {
                validate_remote_name(remote)?;
                args.extend(["--remote", remote.trim()]);
            }
            jj_combined(cwd, &args)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(fields: [&str; 10]) -> String {
        let mut text = fields.join("\x1f");
        text.push('\x1e');
        text
    }

    #[test]
    fn parses_jj_summary_including_brace_renames() {
        let raw = [
            "A extra.txt",
            "M feature.txt",
            "D gone.txt",
            "R sub/{old.txt => new.txt}",
            "C copy.txt",
            "M path with spaces.txt",
            "",
        ]
        .join("\n");
        let files = parse_summary(&raw);

        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "copy.txt",
                "extra.txt",
                "feature.txt",
                "gone.txt",
                "path with spaces.txt",
                "sub/new.txt",
            ]
        );

        let find = |path: &str| files.iter().find(|f| f.path == path).unwrap();
        assert_eq!(find("extra.txt").status, FileStatus::Added);
        assert_eq!(find("feature.txt").status, FileStatus::Modified);
        assert_eq!(find("gone.txt").status, FileStatus::Deleted);
        assert_eq!(find("copy.txt").status, FileStatus::Copied);
        assert_eq!(find("path with spaces.txt").status, FileStatus::Modified);

        let renamed = find("sub/new.txt");
        assert_eq!(renamed.status, FileStatus::Renamed);
        assert_eq!(renamed.orig_path.as_deref(), Some("sub/old.txt"));

        // jj working-copy changes have no staging area.
        assert!(files.iter().all(|f| !f.staged && f.unstaged));
    }

    #[test]
    fn quotes_bookmark_names_as_jj_strings() {
        assert_eq!(jj_quote("main"), r#""main""#);
        assert_eq!(jj_quote("fix#12"), r#""fix#12""#);
        assert_eq!(jj_quote(r#"a"b\c"#), r#""a\"b\\c""#);
        assert!(validate_bookmark_name("feature/x").is_ok());
        assert!(validate_bookmark_name("-x").is_err());
        assert!(validate_bookmark_name("a{b,c}").is_err());
    }

    #[test]
    fn splits_brace_renames_and_ignores_plain_paths() {
        assert_eq!(
            split_jj_rename("sub/{old.txt => new.txt}"),
            Some(("sub/new.txt".to_string(), Some("sub/old.txt".to_string())))
        );
        assert_eq!(
            split_jj_rename("a/b/old_{x => y}.rs"),
            Some(("a/b/old_y.rs".to_string(), Some("a/b/old_x.rs".to_string())))
        );
        assert_eq!(split_jj_rename("plain.txt"), None);
        // Moves into and out of a directory leave one side empty.
        assert_eq!(
            split_jj_rename("d/{x => }/f.txt"),
            Some(("d/f.txt".to_string(), Some("d/x/f.txt".to_string())))
        );
        assert_eq!(
            split_jj_rename("{ => sub}/f.txt"),
            Some(("sub/f.txt".to_string(), Some("f.txt".to_string())))
        );
    }

    #[test]
    fn parses_jj_log_template_output() {
        let wc_id = "abcdef1234567890abcdef1234567890abcdef12";
        let parent_id = "1111111111111111111111111111111111111111";
        let zero = "0000000000000000000000000000000000000000";

        let raw = [
            record([
                wc_id,
                "wcchange",
                &format!("{parent_id},{zero}"),
                "UI Tester",
                "ui@test.local",
                "2025-01-02 03:04",
                "Feature work",
                "main\x1dfeat\x1corigin\x1d\"a,b\"\x1dx\x1cgit",
                "v1.0",
                "1",
            ]),
            record([
                parent_id,
                "basechange",
                zero,
                "Other Author",
                "other@test.local",
                "2025-01-01 00:00",
                "Base change",
                "",
                "",
                "0",
            ]),
            // Virtual root row emitted by jj: must be filtered out.
            record([zero, "zzzz", "", "", "", "", "", "", "", "0"]),
        ]
        .concat();

        let working_copy = WorkingCopyInfo {
            commit_id: wc_id.to_string(),
            change_id: "wcchange".to_string(),
            conflicted: true,
        };
        let commits = parse_commits(&raw, &working_copy);
        assert_eq!(commits.len(), 2);

        let wc = &commits[0];
        assert_eq!(wc.id, wc_id);
        assert_eq!(wc.short_id, &wc_id[..8]);
        assert_eq!(wc.change_id.as_deref(), Some("wcchange"));
        assert!(wc.is_working_copy);
        assert!(wc.conflicted);
        assert_eq!(wc.author, "UI Tester");
        assert_eq!(wc.author_email, "ui@test.local");
        assert_eq!(wc.date, "2025-01-02 03:04");
        assert_eq!(wc.summary, "Feature work");
        // The zero "root" parent must be dropped, leaving the real parent.
        assert_eq!(wc.parents, vec![parent_id.to_string()]);

        let ref_names: Vec<(&str, RefKind)> =
            wc.refs.iter().map(|r| (r.name.as_str(), r.kind)).collect();
        assert_eq!(
            ref_names,
            vec![
                ("main", RefKind::Bookmark),
                ("feat@origin", RefKind::RemoteBranch),
                // Quoted by jj (a `,` needs it); `@git` refs are dropped.
                ("a,b", RefKind::Bookmark),
                ("v1.0", RefKind::Tag),
            ]
        );
        assert!(wc.refs.iter().all(|r| !r.is_head));

        let parent = &commits[1];
        assert!(!parent.is_working_copy);
        assert!(!parent.conflicted);
        assert!(parent.parents.is_empty());
        assert!(parent.refs.is_empty());
    }

    #[test]
    fn parses_remote_list_and_annotate_output() {
        let raw = "origin https://example.com/repo.git\nupstream git@example.com:org/repo.git\n";
        let remotes = parse_remote_list(raw);
        assert_eq!(remotes.len(), 2);
        assert_eq!(remotes[0].name, "origin");
        assert_eq!(remotes[0].fetch_url, "https://example.com/repo.git");
        assert_eq!(remotes[0].push_url, "https://example.com/repo.git");
        assert_eq!(remotes[1].name, "upstream");
        assert_eq!(remotes[1].fetch_url, "git@example.com:org/repo.git");
        assert!(parse_remote_list("").is_empty());

        let annotation = [
            "abcdef12\tUI Tester\t2025-01-02 03:04\t1\tfirst line",
            "12345678\tOther\t2025-01-01 00:00\t2\tsecond\twith tab",
            "malformed line without tabs",
        ]
        .join("\n");
        let lines = parse_annotate_output(&annotation);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].line_no, 1);
        assert_eq!(lines[0].commit, "abcdef12");
        assert_eq!(lines[0].author, "UI Tester");
        assert_eq!(lines[0].date, "2025-01-02 03:04");
        assert_eq!(lines[0].content, "first line");
        assert!(!lines[0].uncommitted);
        assert_eq!(lines[1].line_no, 2);
        assert_eq!(lines[1].content, "second\twith tab");
    }

    #[test]
    fn quotes_bookmark_names_as_revsets() {
        assert_eq!(bookmark_revset("main"), "bookmarks(exact:\"main\")");
        assert_eq!(bookmark_revset("foo|bar"), "bookmarks(exact:\"foo|bar\")");
        assert_eq!(
            bookmark_revset("main@origin"),
            "remote_bookmarks(exact:\"main\", exact:\"origin\")"
        );
        assert_eq!(
            parse_single_bookmark_target("main", "abc123\n").unwrap(),
            "abc123"
        );
        let conflicted = parse_single_bookmark_target("main", "abc123\ndef456\n").unwrap_err();
        assert!(conflicted.contains("conflicted"), "{conflicted}");
        assert!(parse_single_bookmark_target("main", "").is_err());
    }
}
