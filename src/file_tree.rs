//! A commit's file listing as an expandable tree (the details panel's Files
//! tab). Built once per commit; the visible rows are recomputed only when a
//! folder is expanded or collapsed.

use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeRow {
    /// Full path from the repository root (folders without a trailing slash).
    pub path: String,
    pub name: String,
    pub depth: usize,
    pub is_dir: bool,
    pub expanded: bool,
}

#[derive(Default, Debug)]
struct Node {
    dirs: BTreeMap<String, Node>,
    files: Vec<String>,
}

#[derive(Debug, Default)]
pub struct FileTree {
    root: Node,
    pub file_count: usize,
}

impl FileTree {
    pub fn build<'a>(paths: impl IntoIterator<Item = &'a str>) -> Self {
        let mut root = Node::default();
        let mut file_count = 0;
        for path in paths {
            let path = path.trim_end_matches('/');
            if path.is_empty() {
                continue;
            }
            let mut node = &mut root;
            let mut parts = path.split('/').peekable();
            while let Some(part) = parts.next() {
                if parts.peek().is_some() {
                    node = node.dirs.entry(part.to_string()).or_default();
                } else {
                    node.files.push(part.to_string());
                    file_count += 1;
                }
            }
        }
        sort(&mut root);
        Self { root, file_count }
    }

    /// Every folder's path.
    pub fn folder_paths(&self) -> Vec<String> {
        fn walk(node: &Node, prefix: &str, out: &mut Vec<String>) {
            for (name, child) in &node.dirs {
                let path = if prefix.is_empty() {
                    name.clone()
                } else {
                    format!("{prefix}/{name}")
                };
                walk(child, &path, out);
                out.push(path);
            }
        }
        let mut out = Vec::new();
        walk(&self.root, "", &mut out);
        out
    }

    /// Rows to show: folders first, then files, each alphabetical; the
    /// children of folders in `expanded` follow their folder.
    pub fn visible_rows(&self, expanded: &HashSet<String>) -> Vec<TreeRow> {
        let mut rows = Vec::new();
        push_rows(&self.root, "", 0, expanded, &mut rows);
        rows
    }
}

fn sort(node: &mut Node) {
    node.files.sort_by_key(|f| f.to_lowercase());
    for child in node.dirs.values_mut() {
        sort(child);
    }
}

fn push_rows(
    node: &Node,
    prefix: &str,
    depth: usize,
    expanded: &HashSet<String>,
    rows: &mut Vec<TreeRow>,
) {
    let join = |name: &str| {
        if prefix.is_empty() {
            name.to_string()
        } else {
            format!("{prefix}/{name}")
        }
    };
    let mut dirs: Vec<(&String, &Node)> = node.dirs.iter().collect();
    dirs.sort_by_key(|(name, _)| name.to_lowercase());
    for (name, child) in dirs {
        let path = join(name);
        let is_open = expanded.contains(&path);
        rows.push(TreeRow {
            path: path.clone(),
            name: name.clone(),
            depth,
            is_dir: true,
            expanded: is_open,
        });
        if is_open {
            push_rows(child, &path, depth + 1, expanded, rows);
        }
    }
    for name in &node.files {
        rows.push(TreeRow {
            path: join(name),
            name: name.clone(),
            depth,
            is_dir: false,
            expanded: false,
        });
    }
}

/// How a file's contents at a commit are shown.
#[derive(Clone, Debug, PartialEq)]
pub enum FileContent {
    Text(Vec<String>),
    Binary,
    TooLarge(u64),
}

/// Files larger than this are not loaded into the viewer.
pub const MAX_VIEW_BYTES: u64 = 4 * 1024 * 1024;

/// Classify raw file contents: binary if a NUL appears near the start (the
/// heuristic git uses), otherwise text split into lines with tabs expanded.
pub fn classify(bytes: &[u8]) -> FileContent {
    if bytes.len() as u64 > MAX_VIEW_BYTES {
        return FileContent::TooLarge(bytes.len() as u64);
    }
    if bytes.iter().take(8000).any(|b| *b == 0) {
        return FileContent::Binary;
    }
    let text = String::from_utf8_lossy(bytes);
    FileContent::Text(
        text.lines()
            .map(|line| {
                line.strip_suffix('\r')
                    .unwrap_or(line)
                    .replace('\t', "    ")
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_sorted_tree_and_expands_folders() {
        let tree = FileTree::build([
            "README.md",
            "src/main.rs",
            "src/ui/mod.rs",
            "Cargo.toml",
            "src/app.rs",
            "assets/logo.png",
        ]);
        assert_eq!(tree.file_count, 6);
        let names = |rows: &[TreeRow]| -> Vec<String> {
            rows.iter()
                .map(|r| format!("{}{}", "  ".repeat(r.depth), r.name))
                .collect()
        };
        let collapsed = tree.visible_rows(&HashSet::new());
        assert_eq!(
            names(&collapsed),
            ["assets", "src", "Cargo.toml", "README.md"]
        );
        assert!(collapsed[1].is_dir && !collapsed[1].expanded);

        let expanded: HashSet<String> = ["src".to_string(), "src/ui".to_string()].into();
        let rows = tree.visible_rows(&expanded);
        assert_eq!(
            names(&rows),
            [
                "assets",
                "src",
                "  ui",
                "    mod.rs",
                "  app.rs",
                "  main.rs",
                "Cargo.toml",
                "README.md"
            ]
        );
        assert_eq!(rows[3].path, "src/ui/mod.rs");
        assert!(!rows[3].is_dir);
    }

    #[test]
    fn classifies_text_binary_and_large_files() {
        assert_eq!(
            classify(b"a\tb\r\nc\n"),
            FileContent::Text(vec!["a    b".to_string(), "c".to_string()])
        );
        assert_eq!(classify(b"\x89PNG\0\0data"), FileContent::Binary);
        let big = vec![b'x'; (MAX_VIEW_BYTES + 1) as usize];
        assert_eq!(classify(&big), FileContent::TooLarge(MAX_VIEW_BYTES + 1));
        assert_eq!(classify(b""), FileContent::Text(vec![]));
    }
}
