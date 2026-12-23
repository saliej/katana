//! Markdown rendering for commit messages (the Details tab). The text is
//! parsed with `pulldown-cmark` into a small block model (pure data, unit
//! tested), which the renderer turns into GPUI elements: wrapping styled
//! text for paragraphs, lists, quotes, code blocks and tables.

use std::ops::Range;

use gpui::prelude::*;
use gpui::*;
use pulldown_cmark::{Alignment, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::theme;

/// Inline text: the plain characters and the styled ranges within them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Inline {
    pub text: String,
    /// Non-overlapping, in order.
    pub spans: Vec<Span>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub range: Range<usize>,
    pub style: InlineStyle,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct InlineStyle {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: Option<String>,
}

impl InlineStyle {
    fn is_plain(&self) -> bool {
        *self == InlineStyle::default()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Paragraph(Inline),
    Heading(u8, Inline),
    Code(String),
    Quote(Vec<Block>),
    List {
        /// The first number of an ordered list.
        start: Option<u64>,
        items: Vec<Vec<Block>>,
    },
    Table {
        aligns: Vec<Alignment>,
        header: Vec<Inline>,
        rows: Vec<Vec<Inline>>,
    },
    Rule,
}

/// Builds [`Inline`] text from inline events, tracking nested styles.
#[derive(Default)]
struct InlineBuilder {
    inline: Inline,
    style: InlineStyle,
    /// Nesting depth per style, so `**a *b* c**` keeps bold throughout.
    bold: usize,
    italic: usize,
    strike: usize,
}

impl InlineBuilder {
    fn push(&mut self, text: &str, code: bool) {
        if text.is_empty() {
            return;
        }
        let start = self.inline.text.len();
        self.inline.text.push_str(text);
        let mut style = self.style.clone();
        style.code = code;
        if style.is_plain() {
            return;
        }
        let end = self.inline.text.len();
        // Merge with the previous span when the style continues.
        if let Some(last) = self.inline.spans.last_mut()
            && last.range.end == start
            && last.style == style
        {
            last.range.end = end;
            return;
        }
        self.inline.spans.push(Span {
            range: start..end,
            style,
        });
    }

    fn update_style(&mut self) {
        self.style.bold = self.bold > 0;
        self.style.italic = self.italic > 0;
        self.style.strike = self.strike > 0;
    }

    /// Handle an inline event; false if it is not one.
    fn event(&mut self, event: &Event) -> bool {
        match event {
            Event::Text(text) => self.push(text, false),
            Event::Code(text) => self.push(text, true),
            Event::SoftBreak => self.push(" ", false),
            Event::HardBreak => self.push("\n", false),
            Event::Html(html) | Event::InlineHtml(html) => self.push(html, false),
            Event::Start(Tag::Strong) => {
                self.bold += 1;
                self.update_style();
            }
            Event::End(TagEnd::Strong) => {
                self.bold = self.bold.saturating_sub(1);
                self.update_style();
            }
            Event::Start(Tag::Emphasis) => {
                self.italic += 1;
                self.update_style();
            }
            Event::End(TagEnd::Emphasis) => {
                self.italic = self.italic.saturating_sub(1);
                self.update_style();
            }
            Event::Start(Tag::Strikethrough) => {
                self.strike += 1;
                self.update_style();
            }
            Event::End(TagEnd::Strikethrough) => {
                self.strike = self.strike.saturating_sub(1);
                self.update_style();
            }
            Event::Start(Tag::Link { dest_url, .. }) => {
                self.style.link = Some(dest_url.to_string());
            }
            Event::End(TagEnd::Link) => self.style.link = None,
            // Images show their alt text (their children).
            Event::Start(Tag::Image { .. }) | Event::End(TagEnd::Image) => {}
            Event::FootnoteReference(name) => self.push(&format!("[{name}]"), false),
            Event::TaskListMarker(done) => self.push(if *done { "[x] " } else { "[ ] " }, false),
            _ => return false,
        }
        true
    }

    fn take(&mut self) -> Option<Inline> {
        let mut inline = std::mem::take(&mut self.inline);
        // Trim the surrounding whitespace soft breaks can leave.
        let trimmed_start = inline.text.len() - inline.text.trim_start().len();
        if trimmed_start > 0 {
            inline.text.drain(..trimmed_start);
            for span in &mut inline.spans {
                span.range.start = span.range.start.saturating_sub(trimmed_start);
                span.range.end = span.range.end.saturating_sub(trimmed_start);
            }
            inline.spans.retain(|s| s.range.start < s.range.end);
        }
        let len = inline.text.trim_end().len();
        inline.text.truncate(len);
        for span in &mut inline.spans {
            span.range.end = span.range.end.min(len);
        }
        inline.spans.retain(|s| s.range.start < s.range.end);
        (!inline.text.is_empty()).then_some(inline)
    }
}

pub fn parse(text: &str) -> Vec<Block> {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES;
    let events: Vec<Event> = Parser::new_ext(text, options).collect();
    let mut pos = 0;
    blocks(&events, &mut pos, None, 0)
}

/// Quotes and lists nested deeper than this are flattened to plain text:
/// parsing and rendering recurse per level, and a commit message must not be
/// able to exhaust the stack.
const MAX_DEPTH: usize = 12;

/// Parse blocks until `end` (or the end of input), `depth` levels deep.
fn blocks(events: &[Event], pos: &mut usize, end: Option<&TagEnd>, depth: usize) -> Vec<Block> {
    let mut out = Vec::new();
    // Loose inline text (tight list items have no paragraph events).
    let mut pending = InlineBuilder::default();
    let flush = |pending: &mut InlineBuilder, out: &mut Vec<Block>| {
        if let Some(inline) = pending.take() {
            out.push(Block::Paragraph(inline));
        }
    };
    while *pos < events.len() {
        let event = &events[*pos];
        *pos += 1;
        match event {
            Event::End(tag) if Some(tag) == end => break,
            Event::Start(Tag::Paragraph) | Event::End(TagEnd::Paragraph) => {
                flush(&mut pending, &mut out)
            }
            Event::Start(Tag::Heading { level, .. }) => {
                flush(&mut pending, &mut out);
                let mut heading = InlineBuilder::default();
                while *pos < events.len() {
                    let e = &events[*pos];
                    *pos += 1;
                    if matches!(e, Event::End(TagEnd::Heading(_))) {
                        break;
                    }
                    heading.event(e);
                }
                if let Some(inline) = heading.take() {
                    out.push(Block::Heading(heading_level(*level), inline));
                }
            }
            Event::Start(Tag::CodeBlock(_)) => {
                flush(&mut pending, &mut out);
                let mut code = String::new();
                while *pos < events.len() {
                    let e = &events[*pos];
                    *pos += 1;
                    match e {
                        Event::End(TagEnd::CodeBlock) => break,
                        Event::Text(text) => code.push_str(text),
                        _ => {}
                    }
                }
                out.push(Block::Code(code.trim_end_matches('\n').to_string()));
            }
            Event::Start(Tag::BlockQuote(_) | Tag::List(_)) if depth >= MAX_DEPTH => {
                flush(&mut pending, &mut out);
                if let Some(inline) = flatten(events, pos) {
                    out.push(Block::Paragraph(inline));
                }
            }
            Event::Start(Tag::BlockQuote(kind)) => {
                flush(&mut pending, &mut out);
                let inner = blocks(events, pos, Some(&TagEnd::BlockQuote(*kind)), depth + 1);
                out.push(Block::Quote(inner));
            }
            Event::Start(Tag::List(start)) => {
                flush(&mut pending, &mut out);
                let ordered = start.is_some();
                let mut items = Vec::new();
                while *pos < events.len() {
                    let e = &events[*pos];
                    *pos += 1;
                    match e {
                        Event::Start(Tag::Item) => {
                            items.push(blocks(events, pos, Some(&TagEnd::Item), depth + 1));
                        }
                        Event::End(TagEnd::List(o)) if *o == ordered => break,
                        _ => {}
                    }
                }
                out.push(Block::List {
                    start: *start,
                    items,
                });
            }
            Event::Start(Tag::Table(aligns)) => {
                flush(&mut pending, &mut out);
                out.push(table(events, pos, aligns.clone()));
            }
            Event::Rule => {
                flush(&mut pending, &mut out);
                out.push(Block::Rule);
            }
            other => {
                pending.event(other);
            }
        }
    }
    flush(&mut pending, &mut out);
    out
}

fn table(events: &[Event], pos: &mut usize, aligns: Vec<Alignment>) -> Block {
    let mut header = Vec::new();
    let mut rows: Vec<Vec<Inline>> = Vec::new();
    let mut in_head = false;
    let mut cell = InlineBuilder::default();
    while *pos < events.len() {
        let event = &events[*pos];
        *pos += 1;
        match event {
            Event::End(TagEnd::Table) => break,
            Event::Start(Tag::TableHead) => in_head = true,
            Event::End(TagEnd::TableHead) => in_head = false,
            Event::Start(Tag::TableRow) => rows.push(Vec::new()),
            Event::Start(Tag::TableCell) => cell = InlineBuilder::default(),
            Event::End(TagEnd::TableCell) => {
                let inline = cell.take().unwrap_or_default();
                if in_head {
                    header.push(inline);
                } else if let Some(row) = rows.last_mut() {
                    row.push(inline);
                }
            }
            other => {
                cell.event(other);
            }
        }
    }
    Block::Table {
        aligns,
        header,
        rows,
    }
}

/// The text of the element just opened (up to its matching end), as one
/// plain paragraph; iterative, so any nesting depth is fine.
fn flatten(events: &[Event], pos: &mut usize) -> Option<Inline> {
    let mut builder = InlineBuilder::default();
    let mut open = 1usize;
    while *pos < events.len() && open > 0 {
        let event = &events[*pos];
        *pos += 1;
        match event {
            Event::Start(_) => open += 1,
            Event::End(_) => {
                open -= 1;
                if open > 0 {
                    builder.push(" ", false);
                }
            }
            Event::Text(text) => builder.push(text, false),
            Event::Code(text) => builder.push(text, true),
            Event::SoftBreak | Event::HardBreak => builder.push(" ", false),
            _ => {}
        }
    }
    builder.take()
}

fn heading_level(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

// ----------------------------------------------------------------------
// Rendering
// ----------------------------------------------------------------------

/// Render parsed Markdown. `id` scopes the element ids of links.
pub fn render(blocks: &[Block], id: &str) -> AnyElement {
    let mut col = div().flex().flex_col().gap(px(8.)).text_size(px(12.5));
    for (ix, block) in blocks.iter().enumerate() {
        col = col.child(render_block(block, &format!("{id}-{ix}")));
    }
    col.into_any_element()
}

fn render_block(block: &Block, id: &str) -> AnyElement {
    match block {
        Block::Paragraph(inline) => div()
            .line_height(px(19.))
            .text_color(rgb(theme::TEXT))
            .child(inline_text(inline, id))
            .into_any_element(),
        Block::Heading(level, inline) => {
            let size = match level {
                1 => 17.,
                2 => 15.5,
                3 => 14.,
                _ => 13.,
            };
            div()
                .pt(px(4.))
                .text_size(px(size))
                .line_height(px(size + 7.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme::TEXT))
                .child(inline_text(inline, id))
                .into_any_element()
        }
        Block::Code(code) => {
            let mut lines = div().flex().flex_col();
            for line in code.split('\n') {
                lines = lines.child(div().min_h(px(18.)).child(line.to_string()));
            }
            div()
                .px(px(10.))
                .py(px(8.))
                .rounded(px(6.))
                .bg(rgb(theme::BG_PANEL))
                .border_1()
                .border_color(rgb(theme::BORDER))
                .font_family(theme::MONO_FONT)
                .text_size(px(12.))
                .line_height(px(18.))
                .text_color(rgb(theme::TEXT))
                .child(lines)
                .into_any_element()
        }
        Block::Quote(inner) => div()
            .pl(px(10.))
            .border_l_2()
            .border_color(rgb(theme::BORDER_STRONG))
            .text_color(rgb(theme::TEXT_MUTED))
            .child(render(inner, id))
            .into_any_element(),
        Block::List { start, items } => {
            let mut list = div().flex().flex_col().gap(px(3.));
            for (ix, item) in items.iter().enumerate() {
                let marker: AnyElement = match start {
                    Some(first) => div()
                        .flex_none()
                        .w(px(22.))
                        .text_color(rgb(theme::TEXT_DIM))
                        .child(format!("{}.", first + ix as u64))
                        .into_any_element(),
                    None => div()
                        .flex_none()
                        .w(px(22.))
                        .h(px(19.))
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .w(px(5.))
                                .h(px(5.))
                                .rounded(px(3.))
                                .bg(rgb(theme::TEXT_DIM)),
                        )
                        .into_any_element(),
                };
                list = list.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .line_height(px(19.))
                        .child(marker)
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .child(render(item, &format!("{id}-{ix}"))),
                        ),
                );
            }
            list.into_any_element()
        }
        Block::Table {
            aligns,
            header,
            rows,
        } => render_table(aligns, header, rows, id),
        Block::Rule => div()
            .h(px(1.))
            .w_full()
            .bg(rgb(theme::BORDER))
            .into_any_element(),
    }
}

fn render_table(
    aligns: &[Alignment],
    header: &[Inline],
    rows: &[Vec<Inline>],
    id: &str,
) -> AnyElement {
    let cell = |inline: Option<&Inline>, col: usize, cell_id: String| {
        let right = matches!(aligns.get(col), Some(Alignment::Right));
        let center = matches!(aligns.get(col), Some(Alignment::Center));
        div()
            .flex_1()
            .min_w(px(0.))
            .px(px(12.))
            .py(px(7.))
            .flex()
            .when(right, |el| el.justify_end())
            .when(center, |el| el.justify_center())
            .children(inline.map(|inline| inline_text(inline, &cell_id)))
    };
    let columns = header
        .len()
        .max(rows.iter().map(|r| r.len()).max().unwrap_or(0));
    let mut table = div()
        .flex()
        .flex_col()
        .rounded(px(8.))
        .border_1()
        .border_color(rgb(theme::BORDER_STRONG))
        .overflow_hidden()
        .line_height(px(18.));
    if !header.is_empty() {
        let mut row = div()
            .flex()
            .flex_row()
            .bg(rgb(theme::BG_PANEL))
            .text_color(rgb(theme::TEXT_MUTED))
            .font_weight(FontWeight::MEDIUM);
        for col in 0..columns {
            row = row.child(cell(header.get(col), col, format!("{id}-h{col}")));
        }
        table = table.child(row);
    }
    for (r, cells) in rows.iter().enumerate() {
        let mut row = div()
            .flex()
            .flex_row()
            .border_t_1()
            .border_color(rgb(theme::BORDER))
            .text_color(rgb(theme::TEXT));
        for col in 0..columns {
            row = row.child(cell(cells.get(col), col, format!("{id}-r{r}c{col}")));
        }
        table = table.child(row);
    }
    table.into_any_element()
}

/// Styled, wrapping inline text; links open in the browser.
fn inline_text(inline: &Inline, id: &str) -> AnyElement {
    let highlights: Vec<(Range<usize>, HighlightStyle)> = inline
        .spans
        .iter()
        .map(|span| {
            let s = &span.style;
            let mut style = HighlightStyle::default();
            if s.bold {
                style.font_weight = Some(FontWeight::BOLD);
            }
            if s.italic {
                style.font_style = Some(FontStyle::Italic);
            }
            if s.strike {
                style.strikethrough = Some(StrikethroughStyle {
                    thickness: px(1.),
                    color: None,
                });
            }
            if s.code {
                style.color = Some(rgb(theme::ACCENT_BRIGHT).into());
                style.background_color = Some(rgb(theme::BG_SELECTED).into());
            }
            if s.link.is_some() {
                style.color = Some(rgb(theme::ACCENT).into());
                style.underline = Some(UnderlineStyle {
                    thickness: px(1.),
                    color: None,
                    wavy: false,
                });
            }
            (span.range.clone(), style)
        })
        .collect();
    let mono: Vec<(Range<usize>, SharedString)> = inline
        .spans
        .iter()
        .filter(|s| s.style.code)
        .map(|s| (s.range.clone(), theme::MONO_FONT.into()))
        .collect();
    let styled = StyledText::new(inline.text.clone())
        .with_highlights(highlights)
        .with_font_family_overrides(mono);
    let links: Vec<(Range<usize>, String)> = inline
        .spans
        .iter()
        .filter_map(|s| s.style.link.clone().map(|url| (s.range.clone(), url)))
        .collect();
    if links.is_empty() {
        return styled.into_any_element();
    }
    let ranges: Vec<Range<usize>> = links.iter().map(|(range, _)| range.clone()).collect();
    let urls: Vec<String> = links.into_iter().map(|(_, url)| url).collect();
    InteractiveText::new(SharedString::from(id.to_string()), styled)
        .on_click(ranges, move |ix, _window, cx| {
            if let Some(url) = urls.get(ix)
                && is_web_url(url)
            {
                cx.open_url(url);
            }
        })
        .into_any_element()
}

/// Only web links are opened from commit messages.
fn is_web_url(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

#[cfg(test)]
mod tests {
    // Not `super::*`: that brings in gpui's `test` macro, shadowing `#[test]`.
    use super::{Block, MAX_DEPTH, parse};
    use pulldown_cmark::Alignment;

    fn text(blocks: &[Block]) -> Vec<String> {
        blocks
            .iter()
            .map(|b| match b {
                Block::Paragraph(i) => format!("p:{}", i.text),
                Block::Heading(l, i) => format!("h{l}:{}", i.text),
                Block::Code(c) => format!("code:{c}"),
                Block::Quote(inner) => format!("quote:{:?}", text(inner)),
                Block::List { start, items } => format!(
                    "list{}:{:?}",
                    start.map(|s| s.to_string()).unwrap_or_default(),
                    items.iter().map(|i| text(i)).collect::<Vec<_>>()
                ),
                Block::Table { header, rows, .. } => format!(
                    "table:{:?}|{:?}",
                    header.iter().map(|c| c.text.clone()).collect::<Vec<_>>(),
                    rows.iter()
                        .map(|r| r.iter().map(|c| c.text.clone()).collect::<Vec<_>>())
                        .collect::<Vec<_>>()
                ),
                Block::Rule => "rule".to_string(),
            })
            .collect()
    }

    #[test]
    fn parses_a_dependabot_style_message() {
        let md = concat!(
            "Bumps the `cargo-dependencies` group with 2 updates:\n",
            "\n",
            "| Package | From | To |\n",
            "| --- | --- | ---: |\n",
            "| [log](https://github.com/rust-lang/log) | `0.4.34` | `0.4.35` |\n",
            "| zip | 9.8.2 | 9.9.0 |\n",
            "\n",
            "Updates `log` from 0.4.34 to 0.4.35\n",
            "- [Release notes](https://example.invalid/r)\n",
            "- [Commits](https://example.invalid/c)\n",
        );
        let blocks = parse(md);
        assert_eq!(
            text(&blocks),
            [
                "p:Bumps the cargo-dependencies group with 2 updates:",
                "table:[\"Package\", \"From\", \"To\"]|[[\"log\", \"0.4.34\", \"0.4.35\"], [\"zip\", \"9.8.2\", \"9.9.0\"]]",
                "p:Updates log from 0.4.34 to 0.4.35",
                "list:[[\"p:Release notes\"], [\"p:Commits\"]]",
            ]
        );
        let Block::Table { aligns, rows, .. } = &blocks[1] else {
            panic!("expected a table");
        };
        assert_eq!(aligns[2], Alignment::Right);
        let link = &rows[0][0].spans[0];
        assert_eq!(
            link.style.link.as_deref(),
            Some("https://github.com/rust-lang/log")
        );
        let Block::Paragraph(intro) = &blocks[0] else {
            panic!("expected a paragraph");
        };
        let code = &intro.spans[0];
        assert!(code.style.code);
        assert_eq!(&intro.text[code.range.clone()], "cargo-dependencies");
    }

    #[test]
    fn keeps_nested_styles_flat_and_ordered() {
        let blocks = parse("**bold *both* bold** plain ~~gone~~");
        let Block::Paragraph(inline) = &blocks[0] else {
            panic!("expected a paragraph");
        };
        assert_eq!(inline.text, "bold both bold plain gone");
        let styles: Vec<(&str, bool, bool, bool)> = inline
            .spans
            .iter()
            .map(|s| {
                (
                    &inline.text[s.range.clone()],
                    s.style.bold,
                    s.style.italic,
                    s.style.strike,
                )
            })
            .collect();
        assert_eq!(
            styles,
            [
                ("bold ", true, false, false),
                ("both", true, true, false),
                (" bold", true, false, false),
                ("gone", false, false, true),
            ]
        );
        for pair in inline.spans.windows(2) {
            assert!(pair[0].range.end <= pair[1].range.start);
        }
    }

    #[test]
    fn plain_commit_bodies_become_paragraphs_lists_and_code() {
        let md = "Wrapped at 72\ncolumns here.\n\n1. first\n2. second\n\n```\nfenced code\n```\n\n> quoted\n\n---\n# Title";
        assert_eq!(
            text(&parse(md)),
            [
                "p:Wrapped at 72 columns here.",
                "list1:[[\"p:first\"], [\"p:second\"]]",
                "code:fenced code",
                "quote:[\"p:quoted\"]",
                "rule",
                "h1:Title",
            ]
        );
        assert!(parse("").is_empty());
    }

    fn depth(blocks: &[Block]) -> usize {
        blocks
            .iter()
            .map(|b| match b {
                Block::Quote(inner) => 1 + depth(inner),
                Block::List { items, .. } => 1 + items.iter().map(|i| depth(i)).max().unwrap_or(0),
                _ => 0,
            })
            .max()
            .unwrap_or(0)
    }

    #[test]
    fn deep_nesting_is_flattened_not_recursed() {
        let quotes = format!("{}deep text", ">".repeat(100_000));
        let parsed = parse(&quotes);
        assert!(depth(&parsed) <= MAX_DEPTH + 1);
        let lists = format!("{}item", "- ".repeat(20_000));
        let parsed = parse(&lists);
        assert!(depth(&parsed) <= MAX_DEPTH + 1);
        // Moderate nesting is kept as structure.
        let parsed = parse("> > quoted twice");
        assert_eq!(depth(&parsed), 2);
    }
}
