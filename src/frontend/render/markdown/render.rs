//! Markdown parsing (pulldown-cmark, tables only) and semantic layout.
//!
//! `pulldown-cmark` is used with no default features: events become
//! Mote's ordered block/inline tree, then styled lines. No HTML or ANSI
//! intermediate is produced. Table/block heuristics follow the stable
//! block rules of Decision 0047; the incremental scanner lives in
//! `stream.rs` and reuses this layout for each closed block.

use pulldown_cmark::{
    Alignment as MdAlignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd,
};

use super::{MarkdownStyle, TextStyle, WorkStats};
use crate::terminal::frontend::styled::{
    Attributes, Span, StyledLine, Token, display_width, wrap_styled_line,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TableAlign {
    None,
    Left,
    Center,
    Right,
}

impl From<MdAlignment> for TableAlign {
    fn from(value: MdAlignment) -> TableAlign {
        match value {
            MdAlignment::None => TableAlign::None,
            MdAlignment::Left => TableAlign::Left,
            MdAlignment::Center => TableAlign::Center,
            MdAlignment::Right => TableAlign::Right,
        }
    }
}

#[derive(Clone, Debug)]
enum Block {
    Paragraph(Vec<Inline>),
    Heading(u8, Vec<Inline>),
    Code {
        language: Option<String>,
        code: String,
    },
    Quote(Vec<Block>),
    List {
        ordered: bool,
        start: u64,
        items: Vec<Vec<Block>>,
    },
    Table {
        alignments: Vec<TableAlign>,
        header: Vec<Vec<Inline>>,
        rows: Vec<Vec<Vec<Inline>>>,
    },
    Rule,
    Html(String),
}

#[derive(Clone, Debug)]
enum Inline {
    Text(String),
    Code(String),
    Emphasis(Vec<Inline>),
    Strong(Vec<Inline>),
    Strike(Vec<Inline>),
    Link { dest: String, children: Vec<Inline> },
    Image { dest: String, alt: Vec<Inline> },
    SoftBreak,
    HardBreak,
}

fn parse_document(source: &str) -> Vec<Block> {
    let events: Vec<Event<'static>> = Parser::new_ext(
        source,
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS,
    )
    .map(Event::into_static)
    .collect();
    let mut index = 0usize;
    parse_blocks(&events, &mut index, |_| false)
}

fn is_end(end: &TagEnd, predicate: fn(&TagEnd) -> bool) -> bool {
    predicate(end)
}

fn parse_blocks(
    events: &[Event<'static>],
    index: &mut usize,
    stop: fn(&TagEnd) -> bool,
) -> Vec<Block> {
    let mut blocks = Vec::new();
    while *index < events.len() {
        if let Event::End(end) = &events[*index] {
            if is_end(end, stop) {
                *index += 1;
                return blocks;
            }
            *index += 1;
            continue;
        }
        match &events[*index] {
            Event::Rule => {
                *index += 1;
                blocks.push(Block::Rule);
            }
            Event::Start(tag) => match tag {
                Tag::Emphasis
                | Tag::Strong
                | Tag::Strikethrough
                | Tag::Superscript
                | Tag::Subscript
                | Tag::Link { .. }
                | Tag::Image { .. } => {
                    let inlines = parse_inlines(events, index, |end| {
                        matches!(
                            end,
                            TagEnd::Item
                                | TagEnd::List(_)
                                | TagEnd::Paragraph
                                | TagEnd::Heading(_)
                                | TagEnd::BlockQuote(_)
                                | TagEnd::Table
                                | TagEnd::HtmlBlock
                        )
                    });
                    if !inlines.is_empty() {
                        blocks.push(Block::Paragraph(inlines));
                    }
                }
                Tag::Paragraph => {
                    *index += 1;
                    let inlines =
                        parse_inlines(events, index, |end| matches!(end, TagEnd::Paragraph));
                    blocks.push(Block::Paragraph(inlines));
                }
                Tag::Heading { level, .. } => {
                    let level = match level {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        HeadingLevel::H3 => 3,
                        HeadingLevel::H4 => 4,
                        HeadingLevel::H5 => 5,
                        HeadingLevel::H6 => 6,
                    };
                    *index += 1;
                    let inlines =
                        parse_inlines(events, index, |end| matches!(end, TagEnd::Heading(_)));
                    blocks.push(Block::Heading(level, inlines));
                }
                Tag::CodeBlock(kind) => {
                    let language = match kind {
                        CodeBlockKind::Fenced(info) => info
                            .split(|ch: char| ch.is_whitespace() || ch == ',')
                            .next()
                            .filter(|token| !token.is_empty())
                            .map(str::to_string),
                        CodeBlockKind::Indented => None,
                    };
                    *index += 1;
                    let mut code = String::new();
                    while *index < events.len() {
                        match &events[*index] {
                            Event::End(TagEnd::CodeBlock) => {
                                *index += 1;
                                break;
                            }
                            Event::Text(text) => code.push_str(text),
                            Event::SoftBreak | Event::HardBreak => code.push('\n'),
                            _ => {}
                        }
                        *index += 1;
                    }
                    blocks.push(Block::Code { language, code });
                }
                Tag::BlockQuote(_) => {
                    *index += 1;
                    let children =
                        parse_blocks(events, index, |end| matches!(end, TagEnd::BlockQuote(_)));
                    blocks.push(Block::Quote(children));
                }
                Tag::List(start) => {
                    let ordered = start.is_some();
                    let start = start.unwrap_or(1);
                    *index += 1;
                    let items = parse_list(events, index);
                    blocks.push(Block::List {
                        ordered,
                        start,
                        items,
                    });
                }
                Tag::Table(alignments) => {
                    let alignments: Vec<TableAlign> =
                        alignments.iter().copied().map(TableAlign::from).collect();
                    *index += 1;
                    let (header, rows) = parse_table(events, index);
                    blocks.push(Block::Table {
                        alignments,
                        header,
                        rows,
                    });
                }
                Tag::HtmlBlock => {
                    *index += 1;
                    let mut html = String::new();
                    while *index < events.len() {
                        match &events[*index] {
                            Event::End(TagEnd::HtmlBlock) => {
                                *index += 1;
                                break;
                            }
                            Event::Html(text) | Event::Text(text) => html.push_str(text),
                            _ => {}
                        }
                        *index += 1;
                    }
                    blocks.push(Block::Html(html));
                }
                Tag::FootnoteDefinition(_) => {
                    *index += 1;
                    let children = parse_blocks(events, index, |end| {
                        matches!(end, TagEnd::FootnoteDefinition)
                    });
                    blocks.extend(children);
                }
                _ => {
                    *index += 1;
                }
            },
            Event::Text(_)
            | Event::Code(_)
            | Event::Html(_)
            | Event::InlineHtml(_)
            | Event::InlineMath(_)
            | Event::DisplayMath(_)
            | Event::FootnoteReference(_)
            | Event::SoftBreak
            | Event::HardBreak
            | Event::TaskListMarker(_) => {
                let inlines = parse_inlines(events, index, |end| {
                    matches!(
                        end,
                        TagEnd::Item
                            | TagEnd::List(_)
                            | TagEnd::Paragraph
                            | TagEnd::Heading(_)
                            | TagEnd::BlockQuote(_)
                            | TagEnd::Table
                            | TagEnd::HtmlBlock
                    )
                });
                if !inlines.is_empty() {
                    blocks.push(Block::Paragraph(inlines));
                }
            }
            _ => {
                *index += 1;
            }
        }
    }
    blocks
}

fn parse_list(events: &[Event<'static>], index: &mut usize) -> Vec<Vec<Block>> {
    let mut items = Vec::new();
    while *index < events.len() {
        match &events[*index] {
            Event::End(TagEnd::List(_)) => {
                *index += 1;
                break;
            }
            Event::Start(Tag::Item) => {
                *index += 1;
                let blocks = parse_blocks(events, index, |end| matches!(end, TagEnd::Item));
                items.push(blocks);
            }
            _ => {
                *index += 1;
            }
        }
    }
    items
}

fn parse_table(
    events: &[Event<'static>],
    index: &mut usize,
) -> (Vec<Vec<Inline>>, Vec<Vec<Vec<Inline>>>) {
    let mut header = Vec::new();
    let mut rows = Vec::new();
    while *index < events.len() {
        match &events[*index] {
            Event::End(TagEnd::Table) => {
                *index += 1;
                break;
            }
            Event::Start(Tag::TableHead) => {
                *index += 1;
                header = parse_table_row(events, index, |end| matches!(end, TagEnd::TableHead));
            }
            Event::Start(Tag::TableRow) => {
                *index += 1;
                rows.push(parse_table_row(events, index, |end| {
                    matches!(end, TagEnd::TableRow)
                }));
            }
            _ => {
                *index += 1;
            }
        }
    }
    (header, rows)
}

fn parse_table_row(
    events: &[Event<'static>],
    index: &mut usize,
    stop: fn(&TagEnd) -> bool,
) -> Vec<Vec<Inline>> {
    let mut cells = Vec::new();
    while *index < events.len() {
        if let Event::End(end) = &events[*index] {
            if is_end(end, stop) {
                *index += 1;
                break;
            }
            *index += 1;
            continue;
        }
        match &events[*index] {
            Event::Start(Tag::TableCell) => {
                *index += 1;
                cells.push(parse_inlines(events, index, |end| {
                    matches!(end, TagEnd::TableCell)
                }));
            }
            Event::Start(Tag::TableRow) => {
                *index += 1;
                cells.extend(parse_table_row(events, index, |end| {
                    matches!(end, TagEnd::TableRow)
                }));
            }
            _ => {
                *index += 1;
            }
        }
    }
    cells
}

fn parse_inlines(
    events: &[Event<'static>],
    index: &mut usize,
    stop: fn(&TagEnd) -> bool,
) -> Vec<Inline> {
    let mut inlines = Vec::new();
    while *index < events.len() {
        if let Event::End(end) = &events[*index] {
            if is_end(end, stop) {
                return inlines;
            }
            *index += 1;
            continue;
        }
        if matches!(
            &events[*index],
            Event::Start(
                Tag::Paragraph
                    | Tag::Heading { .. }
                    | Tag::CodeBlock(_)
                    | Tag::BlockQuote(_)
                    | Tag::List(_)
                    | Tag::Item
                    | Tag::Table(_)
                    | Tag::HtmlBlock
                    | Tag::FootnoteDefinition(_)
            )
        ) {
            return inlines;
        }
        match &events[*index] {
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                inlines.push(Inline::Text(text.to_string()));
                *index += 1;
            }
            Event::Code(code) => {
                inlines.push(Inline::Code(code.to_string()));
                *index += 1;
            }
            Event::InlineMath(text) | Event::DisplayMath(text) => {
                inlines.push(Inline::Code(text.to_string()));
                *index += 1;
            }
            Event::FootnoteReference(label) => {
                inlines.push(Inline::Text(format!("[^{label}]")));
                *index += 1;
            }
            Event::SoftBreak => {
                inlines.push(Inline::SoftBreak);
                *index += 1;
            }
            Event::HardBreak => {
                inlines.push(Inline::HardBreak);
                *index += 1;
            }
            Event::TaskListMarker(checked) => {
                inlines.push(Inline::Text(
                    if *checked { "[x] " } else { "[ ] " }.to_string(),
                ));
                *index += 1;
            }
            Event::Start(Tag::Emphasis) => {
                *index += 1;
                inlines.push(Inline::Emphasis(parse_inlines(events, index, |end| {
                    matches!(end, TagEnd::Emphasis)
                })));
            }
            Event::Start(Tag::Strong) => {
                *index += 1;
                inlines.push(Inline::Strong(parse_inlines(events, index, |end| {
                    matches!(end, TagEnd::Strong)
                })));
            }
            Event::Start(Tag::Strikethrough) => {
                *index += 1;
                inlines.push(Inline::Strike(parse_inlines(events, index, |end| {
                    matches!(end, TagEnd::Strikethrough)
                })));
            }
            Event::Start(Tag::Superscript) => {
                *index += 1;
                inlines.push(Inline::Emphasis(parse_inlines(events, index, |end| {
                    matches!(end, TagEnd::Superscript)
                })));
            }
            Event::Start(Tag::Subscript) => {
                *index += 1;
                inlines.push(Inline::Emphasis(parse_inlines(events, index, |end| {
                    matches!(end, TagEnd::Subscript)
                })));
            }
            Event::Start(Tag::Link { dest_url, .. }) => {
                let dest = dest_url.to_string();
                *index += 1;
                let children = parse_inlines(events, index, |end| matches!(end, TagEnd::Link));
                inlines.push(Inline::Link { dest, children });
            }
            Event::Start(Tag::Image { dest_url, .. }) => {
                let dest = dest_url.to_string();
                *index += 1;
                let alt = parse_inlines(events, index, |end| matches!(end, TagEnd::Image));
                inlines.push(Inline::Image { dest, alt });
            }
            Event::Start(_) => {
                *index += 1;
            }
            _ => {
                *index += 1;
            }
        }
    }
    inlines
}

/// Render a complete document independently (accepted surface).
pub fn render(source: &str, width: usize, style: &MarkdownStyle) -> Vec<StyledLine> {
    render_untracked(source, width, style)
}

pub fn render_with_stats(
    source: &str,
    width: usize,
    style: &MarkdownStyle,
) -> (Vec<StyledLine>, WorkStats) {
    let mut stats = WorkStats::default();
    let lines = render_tracked(source, width, style, false, &mut stats);
    (lines, stats)
}

pub(crate) fn render_tracked(
    source: &str,
    width: usize,
    style: &MarkdownStyle,
    live: bool,
    stats: &mut WorkStats,
) -> Vec<StyledLine> {
    if live {
        stats.live_parser_calls += 1;
        stats.live_parser_bytes += source.len();
    } else {
        stats.parser_calls += 1;
        stats.parser_bytes += source.len();
    }
    render_untracked(source, width, style)
}

fn render_untracked(source: &str, width: usize, style: &MarkdownStyle) -> Vec<StyledLine> {
    let width = width.max(1);
    let blocks = parse_document(source);
    let mut out = Vec::new();
    layout_blocks(&blocks, width, style, &mut out);
    out
}

fn blank_line() -> StyledLine {
    StyledLine::new(Vec::new())
}

fn span_with_style(text: impl Into<String>, style: &TextStyle, extra: Attributes) -> Span {
    Span {
        text: text.into(),
        token: style.token.clone(),
        attributes: style.attributes.merge(extra),
        background: style.background.clone(),
        url: None,
    }
}

fn push_span(
    spans: &mut Vec<Span>,
    text: &str,
    token: &Token,
    attributes: Attributes,
    bg: Option<&Token>,
) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.token == *token
        && last.attributes == attributes
        && last.background.as_ref() == bg
    {
        last.text.push_str(text);
        return;
    }
    spans.push(Span {
        text: text.to_string(),
        token: token.clone(),
        attributes,
        background: bg.cloned(),
        url: None,
    });
}

fn collect_inlines(
    inlines: &[Inline],
    base: &TextStyle,
    extra: Attributes,
    style: &MarkdownStyle,
    out: &mut Vec<Span>,
) {
    for inline in inlines {
        match inline {
            Inline::Text(text) => {
                push_span(
                    out,
                    text,
                    &base.token,
                    base.attributes.merge(extra),
                    base.background.as_ref(),
                );
            }
            Inline::Code(code) => {
                let attributes = style.inline_code.attributes.merge(extra);
                let background = style
                    .inline_code
                    .background
                    .as_ref()
                    .or(base.background.as_ref());
                push_span(out, code, &style.inline_code.token, attributes, background);
            }
            Inline::Emphasis(children) => {
                collect_inlines(children, base, extra.merge(style.emphasis), style, out);
            }
            Inline::Strong(children) => {
                collect_inlines(children, base, extra.merge(style.strong), style, out);
            }
            Inline::Strike(children) => {
                collect_inlines(children, base, extra.merge(style.strikethrough), style, out);
            }
            Inline::Link { dest, children } => {
                let link_base = TextStyle {
                    token: style.link.token.clone(),
                    attributes: style.link.attributes,
                    background: style.link.background.clone().or(base.background.clone()),
                };
                collect_inlines(children, &link_base, extra, style, out);
                if !dest.is_empty() && plain_inlines(children).trim() != dest.trim() {
                    push_span(
                        out,
                        &format!(" ({dest})"),
                        &style.link_destination.token,
                        style.link_destination.attributes.merge(extra),
                        style
                            .link_destination
                            .background
                            .as_ref()
                            .or(base.background.as_ref()),
                    );
                }
            }
            Inline::Image { dest, alt } => {
                let link_base = TextStyle {
                    token: style.link.token.clone(),
                    attributes: style.link.attributes,
                    background: style.link.background.clone().or(base.background.clone()),
                };
                collect_inlines(alt, &link_base, extra, style, out);
                if !dest.is_empty() {
                    push_span(
                        out,
                        &format!(" (image: {dest})"),
                        &style.link_destination.token,
                        style.link_destination.attributes.merge(extra),
                        style
                            .link_destination
                            .background
                            .as_ref()
                            .or(base.background.as_ref()),
                    );
                }
            }
            Inline::SoftBreak => {
                push_span(
                    out,
                    " ",
                    &base.token,
                    base.attributes.merge(extra),
                    base.background.as_ref(),
                );
            }
            Inline::HardBreak => {
                push_span(
                    out,
                    "\n",
                    &base.token,
                    base.attributes.merge(extra),
                    base.background.as_ref(),
                );
            }
        }
    }
}

fn plain_inlines(inlines: &[Inline]) -> String {
    let mut out = String::new();
    for inline in inlines {
        match inline {
            Inline::Text(text) | Inline::Code(text) => out.push_str(text),
            Inline::Emphasis(children) | Inline::Strong(children) | Inline::Strike(children) => {
                out.push_str(&plain_inlines(children))
            }
            Inline::Link { children, .. } => out.push_str(&plain_inlines(children)),
            Inline::Image { alt, .. } => out.push_str(&plain_inlines(alt)),
            Inline::SoftBreak | Inline::HardBreak => out.push(' '),
        }
    }
    out
}

fn split_span_lines(spans: Vec<Span>) -> Vec<Vec<Span>> {
    let mut lines: Vec<Vec<Span>> = vec![Vec::new()];
    for span in spans {
        let mut first = true;
        for part in span.text.split('\n') {
            if !first {
                lines.push(Vec::new());
            }
            if !part.is_empty() {
                let mut piece = span.clone();
                piece.text = part.to_string();
                lines.last_mut().unwrap().push(piece);
            }
            first = false;
        }
    }
    lines
}

fn inline_lines(
    inlines: &[Inline],
    base: &TextStyle,
    extra: Attributes,
    style: &MarkdownStyle,
) -> Vec<Vec<Span>> {
    let mut spans = Vec::new();
    collect_inlines(inlines, base, extra, style, &mut spans);
    split_span_lines(spans)
}

fn wrap_inline_lines(lines: Vec<Vec<Span>>, width: usize) -> Vec<StyledLine> {
    let mut out = Vec::new();
    for spans in lines {
        let line = StyledLine::new(spans);
        out.extend(wrap_styled_line(&line, width));
    }
    out
}

fn single_line_spans(inlines: &[Inline], base: &TextStyle, style: &MarkdownStyle) -> Vec<Span> {
    let mut spans = Vec::new();
    collect_inlines(inlines, base, Attributes::NONE, style, &mut spans);
    for span in &mut spans {
        span.text = span.text.replace('\n', " ");
    }
    spans
}

pub(crate) fn layout_code_line(
    spans: Vec<Span>,
    width: usize,
    style: &MarkdownStyle,
) -> Vec<StyledLine> {
    let width = width.max(1);
    let indent = style.code_indent.min(width.saturating_sub(1));
    let content_width = width.saturating_sub(indent).max(1);
    let line = StyledLine::new(spans);
    let wrapped = wrap_styled_line(&line, content_width);
    let mut out = Vec::with_capacity(wrapped.len());
    for mut line in wrapped {
        if indent > 0 {
            line.spans.insert(
                0,
                Span::new(" ".repeat(indent), style.code_block.token.clone()),
            );
        }
        out.push(line);
    }
    out
}

fn layout_blocks(blocks: &[Block], width: usize, style: &MarkdownStyle, out: &mut Vec<StyledLine>) {
    let mut first = true;
    for block in blocks {
        let mut lines = Vec::new();
        layout_block(block, width, style, &mut lines);
        if lines.is_empty() {
            continue;
        }
        if !first {
            out.push(blank_line());
        }
        out.extend(lines);
        first = false;
    }
}

fn layout_block(block: &Block, width: usize, style: &MarkdownStyle, out: &mut Vec<StyledLine>) {
    match block {
        Block::Paragraph(inlines) => {
            let lines = inline_lines(inlines, &style.body, Attributes::NONE, style);
            out.extend(wrap_inline_lines(lines, width));
        }
        Block::Heading(level, inlines) => {
            let mut spans = vec![span_with_style(
                format!("{} ", style.heading_marker.repeat(*level as usize)),
                &style.heading,
                Attributes::NONE,
            )];
            let mut body = Vec::new();
            collect_inlines(inlines, &style.heading, Attributes::NONE, style, &mut body);
            spans.extend(body);
            let lines = split_span_lines(spans);
            out.extend(wrap_inline_lines(lines, width));
        }
        Block::Code { language, code } => {
            let mut highlighter = super::highlight::CodeHighlighter::new(language.as_deref());
            for line in code.split_inclusive('\n') {
                let spans = highlighter.highlight_line(line, style);
                out.extend(layout_code_line(spans, width, style));
            }
        }
        Block::Quote(children) => {
            let prefix_text = format!("{} ", style.quote_marker);
            let prefix_width = display_width(&prefix_text);
            let inner_width = width.saturating_sub(prefix_width).max(1);
            let mut inner = Vec::new();
            layout_blocks(children, inner_width, style, &mut inner);
            let prefix = span_with_style(&prefix_text, &style.block_quote, Attributes::NONE);
            for line in inner {
                if line.spans.is_empty() {
                    out.push(blank_line());
                    continue;
                }
                let mut spans = vec![prefix.clone()];
                spans.extend(line.spans);
                out.push(StyledLine {
                    spans,
                    alignment: line.alignment,
                    padding: line.padding,
                    background: line.background,
                });
            }
        }
        Block::List {
            ordered,
            start,
            items,
        } => {
            layout_list(*ordered, *start, items, width, style, out);
        }
        Block::Table {
            alignments,
            header,
            rows,
        } => {
            out.extend(layout_table(alignments, header, rows, width, style));
        }
        Block::Rule => {
            let glyphs = "─".repeat(width.max(1));
            out.push(StyledLine::new(vec![span_with_style(
                glyphs,
                &style.rule,
                Attributes::NONE,
            )]));
        }
        Block::Html(html) => {
            let base = style.body.clone();
            let mut lines = Vec::new();
            for raw in html.lines() {
                let line = StyledLine::new(vec![span_with_style(raw, &base, Attributes::NONE)]);
                lines.extend(wrap_styled_line(&line, width));
            }
            out.extend(lines);
        }
    }
}

fn layout_list(
    ordered: bool,
    start: u64,
    items: &[Vec<Block>],
    width: usize,
    style: &MarkdownStyle,
    out: &mut Vec<StyledLine>,
) {
    let mut number = start;
    for blocks in items {
        let marker = if ordered {
            let marker = format!("{number}. ");
            number += 1;
            marker
        } else {
            format!("{} ", style.list_bullet)
        };
        let marker_width = display_width(&marker).max(1);
        let item_width = width.saturating_sub(marker_width).max(1);
        let mut item_lines = Vec::new();
        layout_blocks(blocks, item_width, style, &mut item_lines);
        if item_lines.is_empty() {
            item_lines.push(StyledLine::new(Vec::new()));
        }
        for (index, line) in item_lines.into_iter().enumerate() {
            if line.spans.is_empty() {
                out.push(blank_line());
                continue;
            }
            let mut spans = Vec::new();
            if index == 0 {
                spans.push(span_with_style(
                    marker.clone(),
                    &style.list_marker,
                    Attributes::NONE,
                ));
            } else {
                spans.push(Span::new(
                    " ".repeat(marker_width),
                    style.list_marker.token.clone(),
                ));
            }
            spans.extend(line.spans);
            out.push(StyledLine {
                spans,
                alignment: line.alignment,
                padding: line.padding,
                background: line.background,
            });
        }
    }
}

fn span_line_width(spans: &[Span]) -> usize {
    spans.iter().map(|span| display_width(&span.text)).sum()
}

fn pad_cell(spans: Vec<Span>, width: usize, align: TableAlign, style: &MarkdownStyle) -> Vec<Span> {
    let content_width = span_line_width(&spans);
    let missing = width.saturating_sub(content_width);
    let (left, right) = match align {
        TableAlign::Right => (missing, 0),
        TableAlign::Center => (missing / 2, missing - missing / 2),
        TableAlign::Left | TableAlign::None => (0, missing),
    };
    let mut padded = Vec::new();
    if left > 0 {
        padded.push(Span::new(
            " ".repeat(left),
            style.table_border.token.clone(),
        ));
    }
    padded.extend(spans);
    if right > 0 {
        padded.push(Span::new(
            " ".repeat(right),
            style.table_border.token.clone(),
        ));
    }
    padded
}

fn layout_table(
    alignments: &[TableAlign],
    header: &[Vec<Inline>],
    rows: &[Vec<Vec<Inline>>],
    width: usize,
    style: &MarkdownStyle,
) -> Vec<StyledLine> {
    let columns = alignments
        .len()
        .max(header.len())
        .max(rows.iter().map(Vec::len).max().unwrap_or(0));
    if columns == 0 {
        return Vec::new();
    }
    let header_style = TextStyle {
        token: style.body.token.clone(),
        attributes: style.body.attributes.merge(style.strong),
        background: style.body.background.clone(),
    };
    let render_row_cells = |cells: &[Vec<Inline>], is_header: bool| -> Vec<Vec<Span>> {
        (0..columns)
            .map(|column| match cells.get(column) {
                Some(inlines) if is_header => single_line_spans(inlines, &header_style, style),
                Some(inlines) => single_line_spans(inlines, &style.body, style),
                None => Vec::new(),
            })
            .collect()
    };
    let header_cells = render_row_cells(header, true);
    let body_cells: Vec<Vec<Vec<Span>>> = rows
        .iter()
        .map(|row| render_row_cells(row, false))
        .collect();

    let separator_width = if columns > 1 { 3 * (columns - 1) } else { 0 };
    let available = width.saturating_sub(separator_width);
    if available < columns {
        // Narrow fallback: stack cells instead of forcing unreadable
        // one-column clipping.
        let mut out = Vec::new();
        let all_rows = std::iter::once(&header_cells).chain(body_cells.iter());
        for (row_index, cells) in all_rows.enumerate() {
            if row_index > 0 {
                out.push(blank_line());
            }
            for cell in cells {
                let line = StyledLine::new(cell.clone());
                out.extend(wrap_styled_line(&line, width.max(1)));
            }
        }
        return out;
    }

    let mut natural = vec![1usize; columns];
    for cells in std::iter::once(&header_cells).chain(body_cells.iter()) {
        for (column, cell) in cells.iter().enumerate() {
            natural[column] = natural[column].max(span_line_width(cell).max(1));
        }
    }
    let natural_total: usize = natural.iter().sum();
    let budget = available.min(natural_total).max(columns);
    let mut widths = vec![1usize; columns];
    let mut remaining = budget.saturating_sub(columns);
    let mut needs: Vec<usize> = natural
        .iter()
        .map(|value| value.saturating_sub(1))
        .collect();
    while remaining > 0 {
        let mut progressed = false;
        for column in 0..columns {
            if remaining == 0 {
                break;
            }
            if needs[column] > 0 {
                widths[column] += 1;
                needs[column] -= 1;
                remaining -= 1;
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }

    let wrap_cells = |cells: &[Vec<Span>]| -> Vec<Vec<StyledLine>> {
        cells
            .iter()
            .enumerate()
            .map(|(column, spans)| {
                let line = StyledLine::new(spans.clone());
                wrap_styled_line(&line, widths[column].max(1))
            })
            .collect()
    };

    let mut out = Vec::new();
    let align = |column: usize| alignments.get(column).copied().unwrap_or(TableAlign::None);
    let emit_row = |cells: &[Vec<Span>], out: &mut Vec<StyledLine>| {
        let wrapped = wrap_cells(cells);
        let height = wrapped.iter().map(Vec::len).max().unwrap_or(1).max(1);
        for visual in 0..height {
            let mut spans = Vec::new();
            for column in 0..columns {
                if column > 0 {
                    spans.push(span_with_style(
                        " │ ",
                        &style.table_border,
                        Attributes::NONE,
                    ));
                }
                let cell_line = wrapped[column].get(visual);
                let cell_spans = cell_line.map(|line| line.spans.clone()).unwrap_or_default();
                spans.extend(pad_cell(cell_spans, widths[column], align(column), style));
            }
            out.push(StyledLine::new(spans));
        }
    };
    emit_row(&header_cells, &mut out);
    if !body_cells.is_empty() || !header_cells.is_empty() {
        let mut delimiter = Vec::new();
        for (column, width) in widths.iter().enumerate() {
            if column > 0 {
                delimiter.push(span_with_style(
                    "─┼─",
                    &style.table_border,
                    Attributes::NONE,
                ));
            }
            delimiter.push(span_with_style(
                "─".repeat(*width),
                &style.table_border,
                Attributes::NONE,
            ));
        }
        out.push(StyledLine::new(delimiter));
    }
    for cells in &body_cells {
        emit_row(cells, &mut out);
    }
    out
}
