//! Conflict markers in a working-tree file: parsing them into clean text
//! and conflicts (Git's `merge`/`diff3` style, and Jujutsu's `diff`,
//! `snapshot` and `git` styles), and writing the file back with each
//! conflict resolved.

/// One side of a conflict: its label and lines (with line endings).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Side {
    pub label: String,
    pub lines: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    /// Two or more sides, in marker order (Git: ours, then theirs).
    pub sides: Vec<Side>,
    /// The common ancestor's lines, when the markers have exactly one.
    pub base: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    Clean(Vec<String>),
    Conflict(Hunk),
}

/// How a conflict is resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    Side(usize),
    /// Every side, in order.
    All,
    /// Every side, last first.
    AllReversed,
    Base,
    /// Text typed in.
    Custom(String),
}

impl Choice {
    pub fn name(&self) -> String {
        match self {
            Choice::Side(ix) => format!("side {}", ix + 1),
            Choice::All => "all".to_string(),
            Choice::AllReversed => "all-reversed".to_string(),
            Choice::Base => "base".to_string(),
            Choice::Custom(_) => "custom".to_string(),
        }
    }
}

/// A marker line: its character, length and the text after it.
fn marker(line: &str) -> Option<(char, usize, &str)> {
    let line = line.trim_end_matches(['\n', '\r']);
    let first = line.chars().next()?;
    if !"<|=>%+-\\".contains(first) {
        return None;
    }
    let len = line.chars().take_while(|&c| c == first).count();
    let rest = &line[len..];
    if len < 7 || !(rest.is_empty() || rest.starts_with(' ')) {
        return None;
    }
    Some((first, len, rest.trim()))
}

/// Which section of a conflict the next lines belong to.
enum Section {
    /// Git: ours (before `|||||||` or `=======`).
    Ours,
    /// Git: the base (after `|||||||`).
    GitBase,
    /// Git: theirs (after `=======`).
    Theirs,
    /// jj: a diff from a base to a side (`%%%%%%%`).
    Diff { base: usize, side: usize },
    /// jj: a side's contents (`+++++++`).
    Side(usize),
    /// jj: a base's contents (`-------`).
    Base,
}

/// Split `text` into clean parts and conflicts. None when it has no
/// complete conflict markers.
pub fn parse(text: &str) -> Option<Vec<Part>> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut parts = Vec::new();
    let mut clean: Vec<String> = Vec::new();
    let mut ix = 0;
    let mut found = false;
    while ix < lines.len() {
        let line = lines[ix];
        // A marker-like line that starts no complete conflict is text.
        if let Some(('<', len, label)) = marker(line)
            && let Some((hunk, next)) = parse_hunk(&lines, ix + 1, len, label)
        {
            if !clean.is_empty() {
                parts.push(Part::Clean(std::mem::take(&mut clean)));
            }
            parts.push(Part::Conflict(hunk));
            found = true;
            ix = next;
        } else {
            clean.push(line.to_string());
            ix += 1;
        }
    }
    if !clean.is_empty() {
        parts.push(Part::Clean(clean));
    }
    found.then_some(parts)
}

/// jj's note on a section whose last line has no line ending.
const NO_NEWLINE: &str = "(no terminating newline)";

/// A section label without jj's no-newline note, and whether it had one.
fn strip_no_newline(label: &str) -> (String, bool) {
    match label.strip_suffix(NO_NEWLINE) {
        Some(rest) => (rest.trim_end().to_string(), true),
        None => (label.to_string(), false),
    }
}

fn drop_final_newline(lines: &mut [String]) {
    if let Some(last) = lines.last_mut() {
        let trimmed = last.trim_end_matches(['\n', '\r']).len();
        last.truncate(trimmed);
    }
}

/// Parse one conflict starting after its `<<<<<<<` line; returns it and the
/// index after its end marker.
fn parse_hunk(lines: &[&str], start: usize, len: usize, label: &str) -> Option<(Hunk, usize)> {
    let mut sides: Vec<Side> = Vec::new();
    let mut bases: Vec<Vec<String>> = Vec::new();
    let mut section: Option<Section> = None;
    // jj's own styles (`%%%%%%%`, `+++++++`, `-------`) open with
    // "conflict N of M"; anything else is Git's (`|||||||`, `=======`), and
    // the other style's markers are text.
    let git_style = !label.to_ascii_lowercase().starts_with("conflict ");
    // A jj `\\\\\\\` line continues the header before it.
    let mut in_header = false;
    let mut side_no_newline: Vec<usize> = Vec::new();
    let mut base_no_newline: Vec<usize> = Vec::new();
    let mut ix = start;
    while ix < lines.len() {
        let line = lines[ix];
        ix += 1;
        let kind = marker(line).filter(|m| m.1 == len).filter(|(c, _, _)| {
            if git_style {
                !matches!(c, '%' | '+' | '-' | '\\')
            } else {
                !matches!(c, '|' | '=')
            }
        });
        if let Some((c, _, rest)) = kind {
            // Another opener: the first was not one.
            if c == '<' {
                return None;
            }
            // Git style: an empty "ours" has no lines before `|`/`=`.
            if section.is_none() && matches!(c, '|' | '=') {
                sides.push(Side {
                    label: label.to_string(),
                    lines: Vec::new(),
                });
                section = Some(Section::Ours);
            }
            let (rest, no_newline) = strip_no_newline(rest);
            match c {
                '>' => {
                    if matches!(section, Some(Section::Theirs))
                        && let Some(side) = sides.last_mut()
                    {
                        side.label = rest;
                    }
                    if sides.len() < 2 {
                        return None;
                    }
                    for &s in &side_no_newline {
                        drop_final_newline(&mut sides[s].lines);
                    }
                    for &b in &base_no_newline {
                        drop_final_newline(&mut bases[b]);
                    }
                    let base = (bases.len() == 1).then(|| bases.remove(0));
                    return Some((Hunk { sides, base }, ix));
                }
                '|' => {
                    bases.push(Vec::new());
                    section = Some(Section::GitBase);
                    continue;
                }
                '=' => {
                    sides.push(Side {
                        label: String::new(),
                        lines: Vec::new(),
                    });
                    section = Some(Section::Theirs);
                    continue;
                }
                '%' => {
                    bases.push(Vec::new());
                    sides.push(Side {
                        label: rest,
                        lines: Vec::new(),
                    });
                    if no_newline {
                        base_no_newline.push(bases.len() - 1);
                    }
                    section = Some(Section::Diff {
                        base: bases.len() - 1,
                        side: sides.len() - 1,
                    });
                    in_header = true;
                    continue;
                }
                '\\' if in_header => {
                    // "to: <side>": the side's own label.
                    if let Some(side) = sides.last_mut() {
                        side.label = rest.trim_start_matches("to:").trim().to_string();
                    }
                    if no_newline {
                        side_no_newline.push(sides.len() - 1);
                    }
                    continue;
                }
                '+' => {
                    sides.push(Side {
                        label: rest,
                        lines: Vec::new(),
                    });
                    if no_newline {
                        side_no_newline.push(sides.len() - 1);
                    }
                    section = Some(Section::Side(sides.len() - 1));
                    in_header = false;
                    continue;
                }
                '-' => {
                    bases.push(Vec::new());
                    if no_newline {
                        base_no_newline.push(bases.len() - 1);
                    }
                    section = Some(Section::Base);
                    in_header = false;
                    continue;
                }
                _ => {}
            }
        }
        in_header = false;
        let section = match &section {
            Some(section) => section,
            None => {
                // Git style: lines right after `<<<<<<<` are ours.
                sides.push(Side {
                    label: label.to_string(),
                    lines: Vec::new(),
                });
                section = Some(Section::Ours);
                section.as_ref().unwrap()
            }
        };
        match section {
            Section::Ours | Section::Theirs => sides.last_mut()?.lines.push(line.to_string()),
            Section::GitBase | Section::Base => bases.last_mut()?.push(line.to_string()),
            Section::Side(side) => sides[*side].lines.push(line.to_string()),
            Section::Diff { base, side } => {
                let (kind, rest) = match line.chars().next() {
                    Some(c @ ('-' | '+' | ' ')) => (c, &line[1..]),
                    // An empty context line may lose its space.
                    _ => (' ', line),
                };
                if kind != '+' {
                    bases[*base].push(rest.to_string());
                }
                if kind != '-' {
                    sides[*side].lines.push(rest.to_string());
                }
            }
        }
    }
    None
}

/// The number of conflicts.
pub fn conflict_count(parts: &[Part]) -> usize {
    parts
        .iter()
        .filter(|p| matches!(p, Part::Conflict(_)))
        .count()
}

/// The file with every conflict resolved by `choices` (one per conflict, in
/// order). Err with the number of conflicts still open.
pub fn resolve(parts: &[Part], choices: &[Option<Choice>]) -> Result<String, usize> {
    let open = choices.iter().filter(|c| c.is_none()).count()
        + conflict_count(parts).saturating_sub(choices.len());
    if open > 0 {
        return Err(open);
    }
    let mut out = String::new();
    let mut conflicts = choices.iter();
    for part in parts {
        match part {
            Part::Clean(lines) => out.extend(lines.iter().map(String::as_str)),
            Part::Conflict(hunk) => {
                let choice = conflicts.next().cloned().flatten().ok_or(1usize)?;
                out.push_str(&resolved_text(hunk, &choice));
            }
        }
    }
    Ok(out)
}

/// What `choice` puts in place of `hunk`.
pub fn resolved_text(hunk: &Hunk, choice: &Choice) -> String {
    let join = |lines: &[String]| lines.concat();
    match choice {
        Choice::Side(ix) => hunk
            .sides
            .get(*ix)
            .map(|s| join(&s.lines))
            .unwrap_or_default(),
        Choice::All => hunk.sides.iter().map(|s| join(&s.lines)).collect(),
        Choice::AllReversed => hunk.sides.iter().rev().map(|s| join(&s.lines)).collect(),
        Choice::Base => hunk.base.as_deref().map(join).unwrap_or_default(),
        Choice::Custom(text) => custom_text(text, hunk),
    }
}

/// Typed text with the line endings of the conflict's own lines (CRLF in a
/// CRLF file) and a final line ending.
fn custom_text(text: &str, hunk: &Hunk) -> String {
    if text.is_empty() {
        return String::new();
    }
    let crlf = hunk
        .sides
        .iter()
        .flat_map(|s| s.lines.iter())
        .any(|l| l.ends_with("\r\n"));
    let eol = if crlf { "\r\n" } else { "\n" };
    let mut out: String = text
        .split_inclusive('\n')
        .map(|l| format!("{}{eol}", l.trim_end_matches(['\n', '\r'])))
        .collect();
    if out.is_empty() {
        out.push_str(eol);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.split_inclusive('\n').map(str::to_string).collect()
    }

    #[test]
    fn parses_git_markers() {
        let text =
            "a\n<<<<<<< HEAD\nours\n||||||| base\nold\n=======\ntheirs\n>>>>>>> feature\nz\n";
        let parts = parse(text).unwrap();
        assert_eq!(parts.len(), 3);
        let Part::Conflict(hunk) = &parts[1] else {
            panic!("{parts:?}")
        };
        assert_eq!(hunk.sides[0].label, "HEAD");
        assert_eq!(hunk.sides[0].lines, lines("ours\n"));
        assert_eq!(hunk.sides[1].label, "feature");
        assert_eq!(hunk.sides[1].lines, lines("theirs\n"));
        assert_eq!(hunk.base, Some(lines("old\n")));
        let choices = [Some(Choice::AllReversed)];
        assert_eq!(resolve(&parts, &choices).unwrap(), "a\ntheirs\nours\nz\n");
        assert_eq!(resolve(&parts, &[None]), Err(1));
        // Without a base section (merge style), with CRLF endings.
        let parts = parse("<<<<<<< HEAD\r\nx\r\n=======\r\ny\r\n>>>>>>> b\r\n").unwrap();
        let Part::Conflict(hunk) = &parts[0] else {
            panic!()
        };
        assert_eq!(hunk.base, None);
        assert_eq!(resolve(&parts, &[Some(Choice::Side(1))]).unwrap(), "y\r\n");
    }

    #[test]
    fn parses_jj_diff_markers() {
        let text = concat!(
            "a\n",
            "<<<<<<< conflict 1 of 1\n",
            "%%%%%%% diff from: lyvs 18a9 \"base\"\n",
            "\\\\\\\\\\\\\\        to: vnqr 0a6b \"side1\"\n",
            " keep\n",
            "-b\n",
            "+B1\n",
            "+++++++ suuv 4b77 \"side2\"\n",
            "keep\n",
            "B2\n",
            ">>>>>>> conflict 1 of 1 ends\n",
            "c\n",
        );
        let parts = parse(text).unwrap();
        let Part::Conflict(hunk) = &parts[1] else {
            panic!("{parts:?}")
        };
        assert_eq!(hunk.sides.len(), 2);
        assert_eq!(hunk.sides[0].label, "vnqr 0a6b \"side1\"");
        assert_eq!(hunk.sides[0].lines, lines("keep\nB1\n"));
        assert_eq!(hunk.sides[1].label, "suuv 4b77 \"side2\"");
        assert_eq!(hunk.sides[1].lines, lines("keep\nB2\n"));
        assert_eq!(hunk.base, Some(lines("keep\nb\n")));
        assert_eq!(
            resolve(&parts, &[Some(Choice::Custom("mine".into()))]).unwrap(),
            "a\nmine\nc\n"
        );
    }

    #[test]
    fn parses_jj_snapshot_markers() {
        let text = concat!(
            "<<<<<<< conflict 1 of 1\n",
            "+++++++ side #1\n",
            "one\n",
            "------- base\n",
            "zero\n",
            "+++++++ side #2\n",
            "two\n",
            ">>>>>>> conflict 1 of 1 ends\n",
        );
        let parts = parse(text).unwrap();
        let Part::Conflict(hunk) = &parts[0] else {
            panic!()
        };
        assert_eq!(hunk.sides[0].lines, lines("one\n"));
        assert_eq!(hunk.sides[1].lines, lines("two\n"));
        assert_eq!(hunk.base, Some(lines("zero\n")));
        assert_eq!(resolve(&parts, &[Some(Choice::Base)]).unwrap(), "zero\n");
    }

    #[test]
    fn handles_stray_markers_styles_and_missing_newlines() {
        // A stray marker in clean text does not hide a real conflict.
        let text = "<<<<<<< not a marker\nx\n<<<<<<< HEAD\na\n=======\nb\n>>>>>>> t\n";
        let parts = parse(text).unwrap();
        assert_eq!(conflict_count(&parts), 1);
        assert_eq!(
            resolve(&parts, &[Some(Choice::Side(1))]).unwrap(),
            "<<<<<<< not a marker\nx\nb\n"
        );
        // jj-looking lines inside a Git conflict are content.
        let parts =
            parse("<<<<<<< HEAD\n+++++++\nmain\n=======\n-------\nfeat\n>>>>>>> f\n").unwrap();
        let Part::Conflict(hunk) = &parts[0] else {
            panic!()
        };
        assert_eq!(hunk.sides[0].lines, lines("+++++++\nmain\n"));
        assert_eq!(hunk.sides[1].lines, lines("-------\nfeat\n"));
        // jj's no-newline note.
        let text = concat!(
            "<<<<<<< conflict 1 of 1\n",
            "+++++++ side #1 (no terminating newline)\n",
            "one\n",
            "+++++++ side #2\n",
            "two\n",
            ">>>>>>> conflict 1 of 1 ends\n",
        );
        let parts = parse(text).unwrap();
        let Part::Conflict(hunk) = &parts[0] else {
            panic!()
        };
        assert_eq!(hunk.sides[0].label, "side #1");
        assert_eq!(resolve(&parts, &[Some(Choice::Side(0))]).unwrap(), "one");
        // Typed text follows the file's CRLF endings.
        let parts = parse("<<<<<<< a\r\nx\r\n=======\r\ny\r\n>>>>>>> b\r\n").unwrap();
        assert_eq!(
            resolve(&parts, &[Some(Choice::Custom("p\nq".into()))]).unwrap(),
            "p\r\nq\r\n"
        );
    }

    #[test]
    fn ignores_text_without_complete_markers() {
        assert_eq!(parse("plain\ntext\n"), None);
        // Unterminated.
        assert_eq!(parse("<<<<<<< HEAD\nx\n=======\ny\n"), None);
        // Marker-like text that is not one.
        assert_eq!(parse("<<<<<<<<x\n=======\n"), None);
        // Markers of another length inside a conflict are content.
        let parts = parse("<<<<<<<< a\n=======\nx\n========\ny\n>>>>>>>> b\n").unwrap();
        let Part::Conflict(hunk) = &parts[0] else {
            panic!()
        };
        assert_eq!(hunk.sides[0].lines, lines("=======\nx\n"));
    }
}
