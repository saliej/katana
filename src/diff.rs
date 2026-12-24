//! Unified diff parsing and commit-graph layout.

use crate::vcs::Commit;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffKind {
    FileHeader,
    Meta,
    Hunk,
    Add,
    Del,
    Context,
}

#[derive(Clone, Debug)]
pub struct DiffLine {
    pub old_no: Option<u32>,
    pub new_no: Option<u32>,
    pub kind: DiffKind,
    pub text: String,
}

/// Parse unified diff text (`git diff` / `jj diff --git`) into numbered lines.
pub fn parse_diff(raw: &str) -> Vec<DiffLine> {
    let mut lines = Vec::new();
    let mut old_line: u32 = 0;
    let mut new_line: u32 = 0;
    let mut old_rem: u32 = 0;
    let mut new_rem: u32 = 0;
    let mut in_hunk = false;
    let mut combined_cols: Option<usize> = None;

    for raw_line in raw.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.starts_with("diff --git")
            || line.starts_with("diff --cc")
            || line.starts_with("diff --combined")
        {
            in_hunk = false;
            combined_cols = None;
            old_rem = 0;
            new_rem = 0;
            lines.push(DiffLine {
                old_no: None,
                new_no: None,
                kind: DiffKind::FileHeader,
                text: line.to_string(),
            });
        } else if line.starts_with("index ")
            || line.starts_with("new file mode")
            || line.starts_with("deleted file mode")
            || line.starts_with("old mode")
            || line.starts_with("new mode")
            || line.starts_with("similarity index")
            || line.starts_with("dissimilarity index")
            || line.starts_with("rename from")
            || line.starts_with("rename to")
            || line.starts_with("copy from")
            || line.starts_with("copy to")
            || line.starts_with("Binary files")
            || line.starts_with("GIT binary patch")
            || line.starts_with("literal ")
            || line.starts_with("delta ")
            || (!in_hunk && (line.starts_with("--- ") || line.starts_with("+++ ")))
        {
            lines.push(DiffLine {
                old_no: None,
                new_no: None,
                kind: DiffKind::Meta,
                text: line.to_string(),
            });
        } else if line.starts_with("@@") {
            let marker_len = line.chars().take_while(|c| *c == '@').count();
            let (old_start, old_count, new_start, new_count) = parse_hunk_header(line);
            old_line = old_start;
            new_line = new_start;
            if marker_len >= 3 {
                // Combined diff (`diff --cc` / `diff --combined`): lines have
                // one prefix column per parent. Termination by single-side
                // counts is ambiguous, so keep the hunk open until the next
                // header/file header and classify by the prefix columns.
                combined_cols = Some(marker_len - 1);
                old_rem = 0;
                new_rem = 0;
                in_hunk = true;
            } else {
                combined_cols = None;
                old_rem = old_count;
                new_rem = new_count;
                in_hunk = old_rem > 0 || new_rem > 0;
            }
            lines.push(DiffLine {
                old_no: None,
                new_no: None,
                kind: DiffKind::Hunk,
                text: line.to_string(),
            });
        } else if line.starts_with('\\') || !in_hunk {
            lines.push(DiffLine {
                old_no: None,
                new_no: None,
                kind: DiffKind::Meta,
                text: line.to_string(),
            });
        } else if let Some(cols) = combined_cols {
            let prefix = line.get(..cols).unwrap_or("");
            let valid_prefix = !prefix.is_empty()
                && prefix.len() == cols
                && prefix.chars().all(|c| matches!(c, ' ' | '+' | '-'));
            if valid_prefix && prefix.chars().all(|c| c == ' ') {
                // Combined diffs have one old-side column per parent; a single
                // old-side number would mix parents, so @@@ hunks only carry
                // result-side line numbers.
                lines.push(DiffLine {
                    old_no: None,
                    new_no: Some(new_line),
                    kind: DiffKind::Context,
                    text: line.to_string(),
                });
                new_line += 1;
            } else if valid_prefix && prefix.contains('+') {
                lines.push(DiffLine {
                    old_no: None,
                    new_no: Some(new_line),
                    kind: DiffKind::Add,
                    text: line.to_string(),
                });
                new_line += 1;
            } else if valid_prefix && prefix.contains('-') {
                lines.push(DiffLine {
                    old_no: None,
                    new_no: None,
                    kind: DiffKind::Del,
                    text: line.to_string(),
                });
            } else {
                lines.push(DiffLine {
                    old_no: None,
                    new_no: None,
                    kind: DiffKind::Meta,
                    text: line.to_string(),
                });
            }
        } else if let Some(rest) = line.strip_prefix('+') {
            lines.push(DiffLine {
                old_no: None,
                new_no: Some(new_line),
                kind: DiffKind::Add,
                text: format!("+{rest}"),
            });
            new_line += 1;
            new_rem = new_rem.saturating_sub(1);
            in_hunk = old_rem > 0 || new_rem > 0;
        } else if let Some(rest) = line.strip_prefix('-') {
            lines.push(DiffLine {
                old_no: Some(old_line),
                new_no: None,
                kind: DiffKind::Del,
                text: format!("-{rest}"),
            });
            old_line += 1;
            old_rem = old_rem.saturating_sub(1);
            in_hunk = old_rem > 0 || new_rem > 0;
        } else if let Some(rest) = line.strip_prefix(' ') {
            lines.push(DiffLine {
                old_no: Some(old_line),
                new_no: Some(new_line),
                kind: DiffKind::Context,
                text: format!(" {rest}"),
            });
            old_line += 1;
            new_line += 1;
            old_rem = old_rem.saturating_sub(1);
            new_rem = new_rem.saturating_sub(1);
            in_hunk = old_rem > 0 || new_rem > 0;
        } else if line.is_empty() && in_hunk {
            lines.push(DiffLine {
                old_no: Some(old_line),
                new_no: Some(new_line),
                kind: DiffKind::Context,
                text: " ".to_string(),
            });
            old_line += 1;
            new_line += 1;
            old_rem = old_rem.saturating_sub(1);
            new_rem = new_rem.saturating_sub(1);
            in_hunk = old_rem > 0 || new_rem > 0;
        } else {
            lines.push(DiffLine {
                old_no: None,
                new_no: None,
                kind: DiffKind::Meta,
                text: line.to_string(),
            });
        }
    }
    lines
}

/// Parse `@@ -old[,count] +new[,count] @@ context` into
/// `(old_start, old_count, new_start, new_count)`.
///
/// Only the range part between the leading `@` markers is inspected; the
/// trailing function context (e.g. `fn f(x: i32) -> i32`) is never tokenized,
/// and only the first `-` and `+` tokens are used.
fn parse_hunk_header(line: &str) -> (u32, u32, u32, u32) {
    let marker_len = line.chars().take_while(|c| *c == '@').count();
    if marker_len < 2 {
        return (0, 1, 0, 1);
    }
    let after = &line[marker_len..];
    let closing = "@".repeat(marker_len);
    let range_part = after.split(&closing).next().unwrap_or(after);
    let mut old_token: Option<&str> = None;
    let mut new_token: Option<&str> = None;
    for token in range_part.split_whitespace() {
        if old_token.is_none() && token.starts_with('-') {
            old_token = Some(&token[1..]);
            continue;
        }
        if new_token.is_none() && token.starts_with('+') {
            new_token = Some(&token[1..]);
        }
        if old_token.is_some() && new_token.is_some() {
            break;
        }
    }
    let old = old_token.map(parse_range).unwrap_or((0, 1));
    let new = new_token.map(parse_range).unwrap_or((0, 1));
    (old.0, old.1, new.0, new.1)
}

fn parse_range(range: &str) -> (u32, u32) {
    let mut parts = range.split(',');
    let start = parts
        .next()
        .and_then(|n| n.parse::<u32>().ok())
        .unwrap_or(0);
    let count = parts
        .next()
        .and_then(|n| n.parse::<u32>().ok())
        .unwrap_or(1);
    (start, count)
}

/// A patch containing only the `hunk`th hunk of a single-file unified diff:
/// the file's header lines followed by that hunk. Built from the raw diff
/// bytes, so line endings, "\\ No newline at end of file" markers and text in
/// any encoding are kept exactly and `git apply` accepts it. None if there is
/// no such hunk.
pub fn hunk_patch(raw: &[u8], hunk: usize) -> Option<Vec<u8>> {
    let lines: Vec<&[u8]> = raw.split_inclusive(|b| *b == b'\n').collect();
    let first_hunk = lines.iter().position(|l| l.starts_with(b"@@"))?;
    let header = &lines[..first_hunk];
    // Only plain two-way diffs can be applied this way.
    if !header
        .first()
        .is_some_and(|l| l.starts_with(b"diff --git "))
    {
        return None;
    }
    let starts: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.starts_with(b"@@ "))
        .map(|(ix, _)| ix)
        .collect();
    let start = *starts.get(hunk)?;
    let end = starts.get(hunk + 1).copied().unwrap_or(lines.len());
    let mut patch: Vec<u8> = header.concat();
    for line in &lines[start..end] {
        patch.extend_from_slice(line);
    }
    if !patch.ends_with(b"\n") {
        patch.push(b'\n');
    }
    Some(patch)
}

/// A row of a side-by-side diff: headers span both columns; other rows put
/// the old line on the left and the new line on the right.
#[derive(Clone, Debug)]
pub enum SplitRow {
    Full(DiffLine),
    Pair {
        left: Option<DiffLine>,
        right: Option<DiffLine>,
    },
}

/// Lay a unified diff out side by side. Context lines appear on both sides;
/// within a hunk, each run of removed lines is paired with the run of added
/// lines that follows it, and the shorter side is padded.
pub fn side_by_side(lines: &[DiffLine]) -> Vec<SplitRow> {
    let mut rows = Vec::with_capacity(lines.len());
    let mut removed: Vec<DiffLine> = Vec::new();
    let mut added: Vec<DiffLine> = Vec::new();
    let flush =
        |rows: &mut Vec<SplitRow>, removed: &mut Vec<DiffLine>, added: &mut Vec<DiffLine>| {
            let count = removed.len().max(added.len());
            let mut left = removed.drain(..);
            let mut right = added.drain(..);
            for _ in 0..count {
                rows.push(SplitRow::Pair {
                    left: left.next(),
                    right: right.next(),
                });
            }
        };
    for line in lines {
        match line.kind {
            DiffKind::Del => {
                // A removal after additions starts a new change block.
                if !added.is_empty() {
                    flush(&mut rows, &mut removed, &mut added);
                }
                removed.push(line.clone());
            }
            DiffKind::Add => added.push(line.clone()),
            DiffKind::Context => {
                flush(&mut rows, &mut removed, &mut added);
                rows.push(SplitRow::Pair {
                    left: Some(line.clone()),
                    right: Some(line.clone()),
                });
            }
            DiffKind::FileHeader | DiffKind::Meta | DiffKind::Hunk => {
                flush(&mut rows, &mut removed, &mut added);
                rows.push(SplitRow::Full(line.clone()));
            }
        }
    }
    flush(&mut rows, &mut removed, &mut added);
    rows
}

/// One file's section of a parsed multi-file diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffFile {
    pub path: String,
    /// `A`dded, `D`eleted, `R`enamed, `C`opied or `M`odified.
    pub status: char,
    /// The file's lines in the parsed diff, header included.
    pub range: std::ops::Range<usize>,
}

/// Split parsed diff lines into per-file sections (each starts at a
/// `diff --git` / `diff --cc` header).
pub fn split_files(lines: &[DiffLine]) -> Vec<DiffFile> {
    let starts: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.kind == DiffKind::FileHeader)
        .map(|(ix, _)| ix)
        .collect();
    starts
        .iter()
        .enumerate()
        .map(|(n, &start)| {
            let end = starts.get(n + 1).copied().unwrap_or(lines.len());
            let section = &lines[start..end];
            let (path, status) = file_identity(section);
            DiffFile {
                path,
                status,
                range: start..end,
            }
        })
        .collect()
}

fn unquote(path: &str) -> String {
    path.strip_prefix('"')
        .and_then(|p| p.strip_suffix('"'))
        .unwrap_or(path)
        .to_string()
}

fn file_identity(section: &[DiffLine]) -> (String, char) {
    let header = section.first().map(|l| l.text.as_str()).unwrap_or("");
    let mut path = if let Some(rest) = header.strip_prefix("diff --git ") {
        // "a/<old> b/<new>": the new path follows the last " b/".
        rest.rfind(" b/")
            .map(|ix| unquote(&rest[ix + 3..]))
            .unwrap_or_else(|| unquote(rest))
    } else {
        let rest = header
            .strip_prefix("diff --cc ")
            .or_else(|| header.strip_prefix("diff --combined "))
            .unwrap_or(header);
        unquote(rest)
    };
    let mut status = 'M';
    for line in section.iter().skip(1) {
        if line.kind == DiffKind::Hunk {
            break;
        }
        let text = line.text.as_str();
        if text.starts_with("new file mode") || text == "--- /dev/null" {
            status = 'A';
        } else if text.starts_with("deleted file mode") || text == "+++ /dev/null" {
            status = 'D';
        } else if let Some(to) = text.strip_prefix("rename to ") {
            status = 'R';
            path = unquote(to);
        } else if let Some(to) = text.strip_prefix("copy to ") {
            status = 'C';
            path = unquote(to);
        } else if let Some(new) = text.strip_prefix("+++ b/") {
            path = unquote(new);
        }
    }
    (path, status)
}

/// Layout information for a single row of the commit graph.
#[derive(Clone, Debug, Default)]
pub struct GraphRow {
    pub node_lane: usize,
    pub color_lane: usize,
    /// Lanes occupied by pending commits before this commit is consumed.
    pub before: Vec<bool>,
    /// True when a line reaches this node from the row above.
    pub incoming: bool,
    /// Lanes that edges from this node flow into at the bottom of the row.
    pub edges: Vec<usize>,
    pub lane_count: usize,
}

/// Compute lane assignments for the commit list.
/// The graph of a selection of commits (search results): parents outside
/// it are left out, so unrelated commits do not leave open lanes behind.
pub fn compute_subset_graph(commits: &[Commit]) -> Vec<GraphRow> {
    let ids: std::collections::HashSet<&str> = commits.iter().map(|c| c.id.as_str()).collect();
    let linked: Vec<Commit> = commits
        .iter()
        .map(|c| Commit {
            parents: c
                .parents
                .iter()
                .filter(|p| ids.contains(p.as_str()))
                .cloned()
                .collect(),
            ..c.clone()
        })
        .collect();
    compute_graph(&linked)
}

pub fn compute_graph(commits: &[Commit]) -> Vec<GraphRow> {
    let mut lanes: Vec<Option<String>> = Vec::new();
    let mut rows = Vec::with_capacity(commits.len());

    for commit in commits {
        let previous = lanes.clone();
        let node_lane = if let Some(idx) = lanes
            .iter()
            .position(|lane| lane.as_deref() == Some(commit.id.as_str()))
        {
            idx
        } else {
            match lanes.iter().position(|lane| lane.is_none()) {
                Some(idx) => {
                    lanes[idx] = Some(commit.id.clone());
                    idx
                }
                None => {
                    lanes.push(Some(commit.id.clone()));
                    lanes.len() - 1
                }
            }
        };

        let before: Vec<bool> = previous.iter().map(|l| l.is_some()).collect();
        let incoming = before.get(node_lane).copied().unwrap_or(false);

        lanes[node_lane] = None;
        let mut node_lane_available = true;
        let mut edges = Vec::new();

        for parent in &commit.parents {
            if let Some(existing) = lanes
                .iter()
                .position(|lane| lane.as_deref() == Some(parent.as_str()))
            {
                edges.push(existing);
                continue;
            }
            let target = if node_lane_available {
                node_lane_available = false;
                node_lane
            } else if let Some(free) = lanes.iter().position(|lane| lane.is_none()) {
                free
            } else {
                lanes.push(None);
                lanes.len() - 1
            };
            lanes[target] = Some(parent.clone());
            edges.push(target);
        }

        let mut lane_count = before.len().max(node_lane + 1);
        for edge in &edges {
            lane_count = lane_count.max(edge + 1);
        }
        while matches!(lanes.last(), Some(None)) {
            lanes.pop();
        }
        if commit.parents.is_empty() {
            lane_count = lane_count.max(1);
        }

        rows.push(GraphRow {
            node_lane,
            color_lane: node_lane,
            before,
            incoming,
            edges,
            lane_count,
        });
    }

    rows
}

#[cfg(test)]
mod tests {
    #[test]
    fn hunk_patch_keeps_the_header_and_one_hunk_exactly() {
        let raw = concat!(
            "diff --git a/f.txt b/f.txt\n",
            "index 111..222 100644\n",
            "--- a/f.txt\n",
            "+++ b/f.txt\n",
            "@@ -1,2 +1,2 @@\n",
            "-one\r\n",
            "+ONE\r\n",
            " two\r\n",
            "@@ -9,1 +9,1 @@\n",
            "-nine\n",
            "+NINE\n",
            "\\ No newline at end of file\n",
        );
        let header = concat!(
            "diff --git a/f.txt b/f.txt\n",
            "index 111..222 100644\n",
            "--- a/f.txt\n",
            "+++ b/f.txt\n",
        );
        let raw = raw.as_bytes();
        assert_eq!(
            hunk_patch(raw, 0).unwrap(),
            format!("{header}@@ -1,2 +1,2 @@\n-one\r\n+ONE\r\n two\r\n").into_bytes()
        );
        assert_eq!(
            hunk_patch(raw, 1).unwrap(),
            format!("{header}@@ -9,1 +9,1 @@\n-nine\n+NINE\n\\ No newline at end of file\n")
                .into_bytes()
        );
        assert!(hunk_patch(raw, 2).is_none());
        // Combined (merge) diffs cannot be applied hunk by hunk.
        assert!(hunk_patch(b"diff --cc f\n@@@ -1 -1 +1 @@@\n", 0).is_none());
        // Bytes that are not UTF-8 (Latin-1 here) pass through untouched.
        let latin1 = b"diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1 +1 @@\n-caf\n+caf\xe9\n";
        assert_eq!(hunk_patch(latin1, 0).unwrap(), latin1.to_vec());
    }

    #[test]
    fn side_by_side_pairs_removals_with_additions() {
        let raw = concat!(
            "diff --git a/f b/f\n",
            "--- a/f\n",
            "+++ b/f\n",
            "@@ -1,5 +1,5 @@\n",
            " keep\n",
            "-old one\n",
            "-old two\n",
            "+new one\n",
            " middle\n",
            "+only added\n",
            "-only removed\n",
            " end\n",
        );
        let rows = side_by_side(&parse_diff(raw));
        let shape: Vec<String> = rows
            .iter()
            .map(|row| match row {
                SplitRow::Full(line) => format!("full {:?}", line.kind),
                SplitRow::Pair { left, right } => format!(
                    "{} | {}",
                    left.as_ref().map(|l| l.text.as_str()).unwrap_or("-"),
                    right.as_ref().map(|l| l.text.as_str()).unwrap_or("-")
                ),
            })
            .collect();
        assert_eq!(
            shape,
            [
                "full FileHeader",
                "full Meta",
                "full Meta",
                "full Hunk",
                " keep |  keep",
                "-old one | +new one",
                "-old two | -",
                " middle |  middle",
                "- | +only added",
                "-only removed | -",
                " end |  end",
            ]
        );
        // Line numbers stay with their side.
        let SplitRow::Pair { left, right } = &rows[5] else {
            panic!("expected a pair");
        };
        assert_eq!(left.as_ref().unwrap().old_no, Some(2));
        assert_eq!(right.as_ref().unwrap().new_no, Some(2));
    }

    #[test]
    fn splits_a_commit_diff_into_files() {
        let raw = concat!(
            "diff --git a/src/lib.rs b/src/lib.rs\n",
            "index 111..222 100644\n",
            "--- a/src/lib.rs\n",
            "+++ b/src/lib.rs\n",
            "@@ -1 +1 @@\n",
            "-old\n",
            "+new\n",
            "diff --git a/docs/new file.md b/docs/new file.md\n",
            "new file mode 100644\n",
            "--- /dev/null\n",
            "+++ b/docs/new file.md\n",
            "@@ -0,0 +1 @@\n",
            "+hello\n",
            "diff --git a/gone.txt b/gone.txt\n",
            "deleted file mode 100644\n",
            "--- a/gone.txt\n",
            "+++ /dev/null\n",
            "@@ -1 +0,0 @@\n",
            "-bye\n",
            "diff --git a/old.rs b/moved.rs\n",
            "similarity index 100%\n",
            "rename from old.rs\n",
            "rename to moved.rs\n",
            "diff --git a/logo.png b/logo.png\n",
            "Binary files a/logo.png and b/logo.png differ\n",
        );
        let lines = parse_diff(raw);
        let files = split_files(&lines);
        let summary: Vec<(&str, char)> =
            files.iter().map(|f| (f.path.as_str(), f.status)).collect();
        assert_eq!(
            summary,
            [
                ("src/lib.rs", 'M'),
                ("docs/new file.md", 'A'),
                ("gone.txt", 'D'),
                ("moved.rs", 'R'),
                ("logo.png", 'M'),
            ]
        );
        assert_eq!(files[0].range, 0..7);
        assert_eq!(files.last().unwrap().range.end, lines.len());
        assert_eq!(lines[files[1].range.start].kind, DiffKind::FileHeader);
    }

    #[test]
    fn combined_merge_diffs_name_their_file() {
        let lines =
            parse_diff("diff --cc src/main.rs\nindex 1,2..3\n@@@ -1,1 -1,1 +1,1 @@@\n+ x\n");
        let files = split_files(&lines);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "src/main.rs");
        assert!(split_files(&[]).is_empty());
    }

    use super::*;

    fn commit(id: &str, parents: &[&str]) -> Commit {
        Commit {
            id: id.to_string(),
            short_id: id.chars().take(7).collect(),
            change_id: None,
            parents: parents.iter().map(|p| p.to_string()).collect(),
            author: "Tester".to_string(),
            author_email: "tester@example.com".to_string(),
            date: "2024-01-01 00:00".to_string(),
            summary: format!("commit {id}"),
            refs: Vec::new(),
            is_working_copy: false,
            conflicted: false,
        }
    }

    #[test]
    fn parses_unified_diff_line_numbers() {
        let raw = [
            "diff --git a/a.txt b/a.txt",
            "index 1111111..2222222 100644",
            "--- a/a.txt",
            "+++ b/a.txt",
            "@@ -1,2 +1,3 @@",
            " context",
            "-old",
            "+new",
            "+extra",
        ]
        .join("\n");
        let lines = parse_diff(&raw);
        let ctx = lines
            .iter()
            .find(|l| l.kind == DiffKind::Context)
            .expect("context line");
        assert_eq!(ctx.old_no, Some(1));
        assert_eq!(ctx.new_no, Some(1));
        assert_eq!(ctx.text, " context");

        let del = lines
            .iter()
            .find(|l| l.kind == DiffKind::Del)
            .expect("deleted line");
        assert_eq!(del.old_no, Some(2));
        assert_eq!(del.new_no, None);
        assert_eq!(del.text, "-old");

        let adds: Vec<&DiffLine> = lines.iter().filter(|l| l.kind == DiffKind::Add).collect();
        assert_eq!(adds.len(), 2);
        assert_eq!(adds[0].new_no, Some(2));
        assert_eq!(adds[1].new_no, Some(3));
        assert_eq!(adds[1].text, "+extra");

        let hunk = lines
            .iter()
            .find(|l| l.kind == DiffKind::Hunk)
            .expect("hunk header");
        assert!(hunk.text.starts_with("@@ -1,2 +1,3 @@"));

        let header = lines
            .iter()
            .find(|l| l.kind == DiffKind::FileHeader)
            .expect("file header");
        assert_eq!(header.text, "diff --git a/a.txt b/a.txt");
    }

    #[test]
    fn parses_rename_and_binary_metadata() {
        let raw = [
            "diff --git a/old b/new",
            "similarity index 100%",
            "rename from old",
            "rename to new",
            "Binary files a/x.bin and b/x.bin differ",
        ]
        .join("\n");
        let lines = parse_diff(&raw);
        assert_eq!(lines[0].kind, DiffKind::FileHeader);
        assert!(lines[1..].iter().all(|l| l.kind == DiffKind::Meta));
        assert!(lines.iter().any(|l| l.text.contains("rename from old")));
    }

    #[test]
    fn diff_line_numbers_restart_for_each_file() {
        let raw = [
            "diff --git a/old.txt b/old.txt",
            "deleted file mode 100644",
            "--- a/old.txt",
            "+++ /dev/null",
            "@@ -10,2 +0,0 @@",
            "-ten",
            "-eleven",
            "\\ No newline at end of file",
            "diff --git a/new.txt b/new.txt",
            "new file mode 100644",
            "--- /dev/null",
            "+++ b/new.txt",
            "@@ -0,0 +1,2 @@",
            "+first",
            "+second",
        ]
        .join("\n");
        let lines = parse_diff(&raw);

        // Both file headers are recognized (two files in one patch).
        let headers: Vec<&DiffLine> = lines
            .iter()
            .filter(|l| l.kind == DiffKind::FileHeader)
            .collect();
        assert_eq!(headers.len(), 2);

        // `--- a/old.txt` and `+++ /dev/null` are metadata, not deletions/additions.
        assert!(
            lines
                .iter()
                .filter(|l| matches!(l.kind, DiffKind::Add | DiffKind::Del))
                .all(|l| l.text == "-ten"
                    || l.text == "-eleven"
                    || l.text == "+first"
                    || l.text == "+second")
        );

        // Line numbers from the first hunk (10, 11) and the reset second hunk (1, 2).
        let dels: Vec<u32> = lines
            .iter()
            .filter(|l| l.kind == DiffKind::Del)
            .filter_map(|l| l.old_no)
            .collect();
        assert_eq!(dels, vec![10, 11]);
        let adds: Vec<u32> = lines
            .iter()
            .filter(|l| l.kind == DiffKind::Add)
            .filter_map(|l| l.new_no)
            .collect();
        assert_eq!(adds, vec![1, 2]);

        // The "\ No newline at end of file" marker is metadata without numbers.
        let no_newline = lines
            .iter()
            .find(|l| l.text.starts_with("\\ No newline"))
            .expect("no-newline marker");
        assert_eq!(no_newline.kind, DiffKind::Meta);
        assert_eq!(no_newline.old_no, None);
        assert_eq!(no_newline.new_no, None);
    }

    #[test]
    fn hunk_header_context_with_arrows_or_minus_does_not_reset_line_numbers() {
        let raw = [
            "diff --git a/src/lib.rs b/src/lib.rs",
            "--- a/src/lib.rs",
            "+++ b/src/lib.rs",
            "@@ -10,4 +10,5 @@ fn f(x: i32) -> i32 { let y = x - 1; }",
            " context a",
            "-old line",
            "+new line",
            "+extra line",
            " context b",
            " context c",
        ]
        .join("\n");
        let lines = parse_diff(&raw);
        let adds: Vec<&DiffLine> = lines.iter().filter(|l| l.kind == DiffKind::Add).collect();
        assert_eq!(adds.len(), 2);
        assert_eq!(adds[0].new_no, Some(11));
        assert_eq!(adds[1].new_no, Some(12));
        let dels: Vec<&DiffLine> = lines.iter().filter(|l| l.kind == DiffKind::Del).collect();
        assert_eq!(dels[0].old_no, Some(11));
        let contexts: Vec<&DiffLine> = lines
            .iter()
            .filter(|l| l.kind == DiffKind::Context)
            .collect();
        assert_eq!(contexts[0].old_no, Some(10));
        assert_eq!(contexts[0].new_no, Some(10));
        assert_eq!(contexts[1].old_no, Some(12));
        assert_eq!(contexts[1].new_no, Some(13));
        assert_eq!(contexts[2].old_no, Some(13));
        assert_eq!(contexts[2].new_no, Some(14));
    }

    #[test]
    fn hunk_content_starting_with_dashes_or_pluses_is_not_a_file_header() {
        let raw = [
            "diff --git a/query.sql b/query.sql",
            "--- a/query.sql",
            "+++ b/query.sql",
            "@@ -1,4 +1,4 @@",
            " SELECT 1;",
            "--- old sql comment",
            "+++ new sql comment",
            " SELECT 2;",
            " SELECT 3;",
        ]
        .join("\n");
        let lines = parse_diff(&raw);
        let meta_headers: Vec<&DiffLine> =
            lines.iter().filter(|l| l.kind == DiffKind::Meta).collect();
        // Only the real ---/+++ file header pair is metadata.
        assert_eq!(meta_headers.len(), 2);
        let dels: Vec<&DiffLine> = lines.iter().filter(|l| l.kind == DiffKind::Del).collect();
        assert_eq!(dels.len(), 1);
        assert_eq!(dels[0].old_no, Some(2));
        assert_eq!(dels[0].text, "--- old sql comment");
        let adds: Vec<&DiffLine> = lines.iter().filter(|l| l.kind == DiffKind::Add).collect();
        assert_eq!(adds.len(), 1);
        assert_eq!(adds[0].new_no, Some(2));
        assert_eq!(adds[0].text, "+++ new sql comment");
        // Trailing context keeps advancing after the pseudo-headers.
        let contexts: Vec<&DiffLine> = lines
            .iter()
            .filter(|l| l.kind == DiffKind::Context)
            .collect();
        assert_eq!(contexts[1].old_no, Some(3));
        assert_eq!(contexts[1].new_no, Some(3));
        assert_eq!(contexts[2].old_no, Some(4));
        assert_eq!(contexts[2].new_no, Some(4));
    }

    #[test]
    fn parses_combined_merge_diff_without_losing_lines() {
        let raw = [
            "diff --cc file.txt",
            "index 1111111,2222222..3333333",
            "--- a/file.txt",
            "+++ b/file.txt",
            "@@@ -1,4 -1,4 +1,4 @@@",
            "  a",
            "- b",
            " -B",
            "++BB",
            "  c",
            "- D",
            " -d",
            "++DD",
        ]
        .join("\n");
        let lines = parse_diff(&raw);
        let kinds: Vec<DiffKind> = lines.iter().map(|l| l.kind).collect();
        assert_eq!(
            kinds,
            vec![
                DiffKind::FileHeader,
                DiffKind::Meta,
                DiffKind::Meta,
                DiffKind::Meta,
                DiffKind::Hunk,
                DiffKind::Context,
                DiffKind::Del,
                DiffKind::Del,
                DiffKind::Add,
                DiffKind::Context,
                DiffKind::Del,
                DiffKind::Del,
                DiffKind::Add,
            ],
            "lines: {lines:#?}"
        );
        assert!(
            lines
                .iter()
                .filter(|l| l.kind == DiffKind::Meta)
                .all(|l| l.old_no.is_none())
        );
        let adds: Vec<&DiffLine> = lines.iter().filter(|l| l.kind == DiffKind::Add).collect();
        assert_eq!(adds[0].new_no, Some(2));
        assert_eq!(adds[0].text, "++BB");
        assert_eq!(adds[1].new_no, Some(4));
        assert_eq!(adds[1].text, "++DD");
        let contexts: Vec<&DiffLine> = lines
            .iter()
            .filter(|l| l.kind == DiffKind::Context)
            .collect();
        assert_eq!(contexts[0].old_no, None);
        assert_eq!(contexts[0].new_no, Some(1));
        assert_eq!(contexts[1].old_no, None);
        assert_eq!(contexts[1].new_no, Some(3));
        let dels: Vec<&DiffLine> = lines.iter().filter(|l| l.kind == DiffKind::Del).collect();
        assert_eq!(dels.len(), 4);
        assert!(
            dels.iter()
                .all(|l| l.old_no.is_none() && l.new_no.is_none())
        );
    }

    #[test]
    fn parse_diff_of_empty_input_is_empty() {
        assert!(parse_diff("").is_empty());
        // A patch with a binary notice still produces a file header and metadata.
        let binary = parse_diff(
            "diff --git a/img.png b/img.png\nBinary files a/img.png and b/img.png differ\n",
        );
        assert_eq!(binary.len(), 2);
        assert_eq!(binary[0].kind, DiffKind::FileHeader);
        assert_eq!(binary[1].kind, DiffKind::Meta);
    }

    #[test]
    fn graph_handles_branching_and_merges() {
        // c3 is a merge of c2 and b1; both c2 and b1 descend from c1.
        let commits = vec![
            commit("c3", &["c2", "b1"]),
            commit("b1", &["c1"]),
            commit("c2", &["c1"]),
            commit("c1", &[]),
        ];
        let rows = compute_graph(&commits);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].node_lane, 0);
        assert_eq!(rows[0].edges.len(), 2);
        assert!(!rows[0].incoming);

        // b1 lands on the secondary lane created for it.
        assert_eq!(rows[1].node_lane, 1);

        // c2 reuses lane 0 and merges back into lane 1 where c1 waits.
        assert_eq!(rows[2].node_lane, 0);
        assert_eq!(rows[2].edges, vec![1]);

        // c1 is reached through the second lane.
        assert_eq!(rows[3].node_lane, 1);
        assert!(rows[3].edges.is_empty());
    }

    #[test]
    fn graph_for_linear_history_stays_in_one_lane() {
        let commits = vec![
            commit("c3", &["c2"]),
            commit("c2", &["c1"]),
            commit("c1", &[]),
        ];
        let rows = compute_graph(&commits);
        assert!(rows.iter().all(|r| r.node_lane == 0));
        assert!(rows.iter().all(|r| r.lane_count == 1));
        assert!(rows[0].edges == vec![0]);
        assert!(rows[1].edges == vec![0]);
        assert!(rows[2].edges.is_empty());
    }
}
