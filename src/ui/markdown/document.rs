// SPDX-License-Identifier: Apache-2.0

//! Document layout from one parse. Code blocks use app layout; lists, tables and their
//! enclosing containers render through `tui-markdown`.

use std::ops::Range;

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Tag};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use tui_markdown::StyleSheet as _;

use super::super::highlight;
use super::super::wrap::{
    StyledChunk, display_width, split_line_at_width, wrap_lines_with_control,
    wrap_styled_chunks_with_hanging_prefix,
};
use super::MarkdownStyle;
use crate::ui::layout_control::LayoutControl;

#[derive(Clone, Copy)]
struct Layout<'s> {
    source: &'s str,
    width: u16,
    bg: Option<Color>,
    preserve_newlines: bool,
    control: &'s LayoutControl<'s>,
}

enum Node<'a> {
    Block(Tag<'a>, Range<usize>, Vec<Self>),
    Inline(Event<'a>, Range<usize>),
}

impl<'a> Node<'a> {
    fn into_owned(self) -> Node<'static> {
        match self {
            Self::Block(tag, range, children) => Node::Block(
                tag.into_static(),
                range,
                children.into_iter().map(Node::into_owned).collect(),
            ),
            Self::Inline(event, range) => Node::Inline(event.into_static(), range),
        }
    }

    fn range(&self) -> &Range<usize> {
        match self {
            Self::Block(_, range, _) | Self::Inline(_, range) => range,
        }
    }

    fn contains_list_or_table(&self) -> bool {
        match self {
            Self::Block(Tag::List(_) | Tag::Table(_), _, _) => true,
            Self::Block(_, _, children) => children.iter().any(Self::contains_list_or_table),
            Self::Inline(_, _) => false,
        }
    }

    /// Keep lists, tables and their enclosing containers together in the crate renderer.
    fn needs_layout(&self) -> bool {
        if self.contains_list_or_table() {
            return false;
        }
        match self {
            Self::Block(Tag::CodeBlock(_), _, _) => true,
            Self::Block(_, _, children) => children.iter().any(Self::needs_layout),
            Self::Inline(_, _) => false,
        }
    }

    fn append_events(
        &self,
        preserve_newlines: bool,
        control: &LayoutControl<'_>,
        out: &mut Vec<Event<'a>>,
    ) {
        if control.cancelled() {
            return;
        }
        match self {
            Self::Block(tag, _, children) => {
                out.push(Event::Start(tag.clone()));
                for child in children {
                    child.append_events(preserve_newlines, control, out);
                }
                out.push(Event::End(tag.to_end()));
            }
            Self::Inline(Event::SoftBreak, _) if preserve_newlines => out.push(Event::HardBreak),
            Self::Inline(event, _) => out.push(event.clone()),
        }
    }
}

fn nodes<'a>(
    events: &mut impl Iterator<Item = (Event<'a>, Range<usize>)>,
    control: &LayoutControl<'_>,
) -> (Vec<Node<'a>>, usize) {
    let mut out = Vec::new();
    let mut end = 0;
    while let Some((event, range)) = events.next() {
        if control.cancelled() {
            return (Vec::new(), end);
        }
        end = range.end;
        match event {
            Event::Start(tag) => {
                let (children, block_end) = nodes(events, control);
                out.push(Node::Block(tag, range.start..block_end, children));
            }
            Event::End(_) => break,
            _ => out.push(Node::Inline(event, range)),
        }
    }
    (out, end)
}

pub(super) fn render(
    source: &str,
    width: u16,
    bg: Option<Color>,
    preserve_newlines: bool,
    definitions: &crate::markdown::LinkDefinitions,
    control: &LayoutControl<'_>,
) -> Vec<Line<'static>> {
    if control.cancelled() {
        return Vec::new();
    }
    let (nodes, _) = nodes(
        &mut crate::markdown::parser_with_definitions(source, definitions).into_offset_iter(),
        control,
    );
    let mut out = Vec::new();
    render_document(&nodes, Layout { source, width, bg, preserve_newlines, control }, "", &mut out);
    out
}

/// Active document state. All callers drain or resume this same layout path.
#[derive(Default)]
struct DocumentState {
    next_node: usize,
    separate_next: bool,
    previous_nonblank: bool,
    code: Option<CodeRows>,
}

pub(crate) struct DocumentCursor {
    nodes: Vec<Node<'static>>,
    state: DocumentState,
}

/// One layout step: logical rows, plus their rows wrapped at the layout width when known.
pub(crate) struct DocumentRows {
    /// Empty when cached code rows are replayed: those come only wrapped, so a long fence is
    /// not copied twice per frame. Code rows follow their label row, so no caller needs them to
    /// trim leading blank rows.
    pub(crate) lines: Vec<Line<'static>>,
    pub(crate) wrapped: Option<Vec<Line<'static>>>,
    /// Whether the last logical row of replayed code rows has visible text.
    replayed_ends_nonblank: Option<bool>,
}

impl DocumentRows {
    fn logical(lines: Vec<Line<'static>>, wrapped: Option<Vec<Line<'static>>>) -> Self {
        Self { lines, wrapped, replayed_ends_nonblank: None }
    }
}

impl DocumentCursor {
    /// `definitions` resolves reference links defined outside `source`, in another block of the
    /// same message. Pass an empty set for text that is laid out whole.
    pub(crate) fn new(
        source: &str,
        definitions: &crate::markdown::LinkDefinitions,
        control: &LayoutControl<'_>,
    ) -> Self {
        let (parsed, _) = nodes(
            &mut crate::markdown::parser_with_definitions(source, definitions).into_offset_iter(),
            control,
        );
        Self {
            nodes: parsed.into_iter().map(Node::into_owned).collect(),
            state: DocumentState::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn next(
        &mut self,
        source: &str,
        width: u16,
        bg: Option<Color>,
        preserve_newlines: bool,
        control: &LayoutControl<'_>,
    ) -> Option<Vec<Line<'static>>> {
        let layout = Layout { source, width, bg, preserve_newlines, control };
        self.state.next(&self.nodes, layout, "", None).map(|rows| rows.lines)
    }

    /// Like `next`, but code lines reuse and extend `cache`, and come back already wrapped.
    pub(crate) fn next_rows(
        &mut self,
        source: &str,
        width: u16,
        bg: Option<Color>,
        preserve_newlines: bool,
        control: &LayoutControl<'_>,
        cache: &mut CodeRowsCache,
    ) -> Option<DocumentRows> {
        let layout = Layout { source, width, bg, preserve_newlines, control };
        self.state.next(&self.nodes, layout, "", Some(cache))
    }
}

impl DocumentState {
    fn next(
        &mut self,
        nodes: &[Node<'_>],
        layout: Layout<'_>,
        prefix: &str,
        mut cache: Option<&mut CodeRowsCache>,
    ) -> Option<DocumentRows> {
        if layout.control.cancelled() {
            return None;
        }
        let mut out = Vec::new();
        if let Some(code) = &mut self.code {
            if let Some(rows) = code.next(prefix, layout, cache.as_deref_mut()) {
                match rows.replayed_ends_nonblank {
                    Some(nonblank) => self.previous_nonblank = nonblank,
                    None => self.remember(&rows.lines),
                }
                return Some(rows);
            }
            self.code = None;
        }
        let node = nodes.get(self.next_node)?;
        if node.needs_layout() {
            if std::mem::take(&mut self.separate_next)
                || matches!(node, Node::Block(Tag::CodeBlock(_), _, _))
            {
                push_gap(layout.bg, &mut out, self.previous_nonblank);
            }
            preserve_separator(
                layout.source,
                node.range().start,
                layout.bg,
                &mut out,
                self.previous_nonblank,
            );
            match node {
                Node::Block(Tag::CodeBlock(kind), _, content) => {
                    let (label, mut code) = CodeRows::new(kind, content);
                    if let Some(cache) = cache {
                        code.bind(cache);
                    }
                    out.extend(prefix_block_lines(vec![label], prefix, layout.width, layout.bg));
                    self.code = Some(code);
                    self.separate_next = true;
                }
                Node::Block(Tag::BlockQuote(_), _, children) => {
                    render_document(children, layout, &format!("{prefix}> "), &mut out);
                }
                Node::Block(_, _, children) => render_document(children, layout, prefix, &mut out),
                Node::Inline(_, _) => {}
            }
            self.next_node += 1;
        } else {
            if std::mem::take(&mut self.separate_next) {
                push_gap(layout.bg, &mut out, self.previous_nonblank);
            }
            self.plain(nodes, layout, prefix, &mut out);
        }
        self.remember(&out);
        Some(DocumentRows::logical(out, None))
    }

    fn plain(
        &mut self,
        nodes: &[Node<'_>],
        layout: Layout<'_>,
        prefix: &str,
        out: &mut Vec<Line<'static>>,
    ) {
        let node = &nodes[self.next_node];
        if prefix.is_empty() {
            preserve_separator(
                layout.source,
                node.range().start,
                layout.bg,
                out,
                self.previous_nonblank,
            );
            let start = self.next_node;
            while self.next_node < nodes.len() && !nodes[self.next_node].needs_layout() {
                self.next_node += 1;
            }
            let run = nodes[start..self.next_node].iter().collect::<Vec<_>>();
            render_plain(&run, layout, out);
        } else {
            if let Node::Block(Tag::BlockQuote(_), _, children) = node {
                render_document(children, layout, &format!("{prefix}> "), out);
            } else {
                let mut spans = Vec::new();
                inline_spans(node, MarkdownStyle.blockquote(), layout, &mut spans);
                let spans = crate::ui::hyperlink::linkify_spans(spans);
                out.extend(prefix_lines(vec![Line::from(spans)], prefix, layout.width, layout.bg));
            }
            self.next_node += 1;
        }
    }

    fn remember(&mut self, rows: &[Line<'static>]) {
        if let Some(nonblank) = ends_nonblank(rows) {
            self.previous_nonblank = nonblank;
        }
    }
}

fn ends_nonblank(rows: &[Line<'static>]) -> Option<bool> {
    rows.last().map(|last| last.spans.iter().any(|span| !span.content.trim().is_empty()))
}

fn render_document(
    nodes: &[Node<'_>],
    layout: Layout<'_>,
    prefix: &str,
    out: &mut Vec<Line<'static>>,
) {
    let mut state = DocumentState {
        previous_nonblank: out
            .last()
            .is_some_and(|line| line.spans.iter().any(|span| !span.content.trim().is_empty())),
        ..Default::default()
    };
    while let Some(rows) = state.next(nodes, layout, prefix, None) {
        out.extend(rows.lines);
    }
}

struct CodeRows {
    code: String,
    language: String,
    /// The cache entry this layout reads and extends. The cache owns it, so a layout that stops
    /// midway leaves everything it highlighted for the next one.
    entry: Option<u64>,
    /// Complete lines laid out so far.
    line: usize,
    next_byte: usize,
    /// Highlighter state after `code[..next_byte]`, when this layout highlighted the last line.
    highlighter: Option<highlight::SourceHighlighter>,
    empty_pending: bool,
}

/// Most recently laid out code blocks. Highlighting depends only on the source and wrapping only
/// on the layout, so each block keeps one highlighted copy of its complete lines and wraps it per
/// width: a resize wraps again without highlighting again. A streaming fence is laid out on every
/// frame while it grows; its complete lines never change, so only new lines are highlighted.
#[derive(Default)]
pub(crate) struct CodeRowsCache {
    entries: Vec<CodeEntry>,
    next_id: u64,
}

const CODE_ROWS_CACHE_ENTRIES: usize = 4;
/// Layouts kept per block, enough to resize back and forth without wrapping again.
const CODE_ROWS_CACHE_LAYOUTS: usize = 2;
const CODE_ROWS_CACHE_MAX_SOURCE_BYTES: usize = 512 * 1024;

struct CodeEntry {
    id: u64,
    language: String,
    /// The complete lines highlighted so far, each ending with a newline. Only ever extended, so a
    /// prefix that matched a layout's code keeps matching it.
    source: String,
    /// The highlighted logical line of each line of `source`.
    lines: Vec<Line<'static>>,
    /// Highlighter state after `source`; `None` while it is empty.
    resume: Option<highlight::SourceHighlightSnapshot>,
    /// Wrapped rows of the leading `lines`, per layout, most recently used last.
    layouts: Vec<CodeLayout>,
}

struct CodeLayout {
    width: u16,
    bg: Option<Color>,
    prefix: String,
    rows: Vec<CachedCodeLine>,
}

struct CachedCodeLine {
    wrapped: Vec<Line<'static>>,
    ends_nonblank: Option<bool>,
}

impl CodeRowsCache {
    /// The entry with the longest highlighted prefix of `code`, or a new empty one.
    fn bind(&mut self, code: &str, language: &str) -> u64 {
        let found = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                entry.language == language && code.starts_with(entry.source.as_str())
            })
            .max_by_key(|(_, entry)| entry.source.len())
            .map(|(index, _)| index);
        let entry = if let Some(index) = found {
            self.entries.remove(index)
        } else {
            if self.entries.len() >= CODE_ROWS_CACHE_ENTRIES {
                self.entries.remove(0);
            }
            self.next_id += 1;
            CodeEntry {
                id: self.next_id,
                language: language.to_owned(),
                source: String::new(),
                lines: Vec::new(),
                resume: None,
                layouts: Vec::new(),
            }
        };
        let id = entry.id;
        self.entries.push(entry);
        id
    }

    fn entry(&mut self, id: u64) -> Option<&mut CodeEntry> {
        self.entries.iter_mut().find(|entry| entry.id == id)
    }
}

impl CodeEntry {
    /// Whether the line starting at byte `start` was highlighted from `source_line`. Another
    /// layout may have extended the entry with different lines.
    fn has_line(&self, start: usize, source_line: &str) -> bool {
        self.source.get(start..start + source_line.len()) == Some(source_line)
    }

    /// Records the next complete line and the highlighter state after it.
    fn push_line(
        &mut self,
        source_line: &str,
        line: Line<'static>,
        highlighter: &highlight::SourceHighlighter,
    ) {
        if self.source.len() + source_line.len() > CODE_ROWS_CACHE_MAX_SOURCE_BYTES {
            return;
        }
        self.source.push_str(source_line);
        self.lines.push(line);
        self.resume = Some(highlighter.snapshot());
    }

    /// The index of the rows for this layout, created if needed and marked most recently used.
    fn layout(&mut self, prefix: &str, layout: Layout<'_>) -> usize {
        let found = self.layouts.iter().position(|cached| {
            cached.width == layout.width && cached.bg == layout.bg && cached.prefix == prefix
        });
        let cached = if let Some(index) = found {
            self.layouts.remove(index)
        } else {
            if self.layouts.len() >= CODE_ROWS_CACHE_LAYOUTS {
                self.layouts.remove(0);
            }
            CodeLayout {
                width: layout.width,
                bg: layout.bg,
                prefix: prefix.to_owned(),
                rows: Vec::new(),
            }
        };
        self.layouts.push(cached);
        self.layouts.len() - 1
    }

    /// The rows of highlighted line `index`, wrapped once per layout.
    fn rows(&mut self, index: usize, prefix: &str, layout: Layout<'_>) -> DocumentRows {
        let at = self.layout(prefix, layout);
        if let Some(cached) = self.layouts[at].rows.get(index) {
            return DocumentRows {
                lines: Vec::new(),
                wrapped: Some(cached.wrapped.clone()),
                replayed_ends_nonblank: cached.ends_nonblank,
            };
        }
        let (lines, wrapped) = wrap_code_line(self.lines[index].clone(), prefix, layout);
        self.remember_rows(at, index, &lines, &wrapped, layout);
        DocumentRows::logical(lines, Some(wrapped))
    }

    fn remember_rows(
        &mut self,
        at: usize,
        index: usize,
        lines: &[Line<'static>],
        wrapped: &[Line<'static>],
        layout: Layout<'_>,
    ) {
        let rows = &mut self.layouts[at].rows;
        if rows.len() == index && !layout.control.cancelled() {
            rows.push(CachedCodeLine {
                wrapped: wrapped.to_vec(),
                ends_nonblank: ends_nonblank(lines),
            });
        }
    }
}

fn wrap_code_line(
    line: Line<'static>,
    prefix: &str,
    layout: Layout<'_>,
) -> (Vec<Line<'static>>, Vec<Line<'static>>) {
    let lines = prefix_block_lines(vec![line], prefix, layout.width, layout.bg);
    let wrapped = wrap_lines_with_control(&lines, layout.width, layout.control);
    (lines, wrapped)
}

impl CodeRows {
    fn new(kind: &CodeBlockKind<'_>, content: &[Node<'_>]) -> (Line<'static>, Self) {
        let mut code = content
            .iter()
            .filter_map(|node| match node {
                Node::Inline(Event::Text(text), _) => Some(text.as_ref()),
                _ => None,
            })
            .collect::<String>();
        if code.ends_with('\n') {
            code.pop();
        }
        let language = match kind {
            CodeBlockKind::Fenced(info) => info.split([' ', '\t', ',']).next().unwrap_or_default(),
            CodeBlockKind::Indented => "",
        }
        .to_owned();
        let label = if language.is_empty() { "code" } else { &language };
        let line = Line::from(Span::styled(label.to_owned(), MarkdownStyle::code_label()));
        let empty_pending = code.is_empty() || code.ends_with('\n');
        (
            line,
            Self {
                code,
                language,
                entry: None,
                line: 0,
                next_byte: 0,
                highlighter: None,
                empty_pending,
            },
        )
    }

    /// Continue from the longest cached highlighting of this block's leading lines.
    fn bind(&mut self, cache: &mut CodeRowsCache) {
        self.entry = Some(cache.bind(&self.code, &self.language));
    }

    fn language_hint(&self) -> Option<&str> {
        (!self.language.is_empty()).then_some(self.language.as_str())
    }

    fn next(
        &mut self,
        prefix: &str,
        layout: Layout<'_>,
        cache: Option<&mut CodeRowsCache>,
    ) -> Option<DocumentRows> {
        if self.next_byte >= self.code.len() {
            if !std::mem::take(&mut self.empty_pending) {
                return None;
            }
            if self.code.is_empty() {
                // Resolve the syntax even for an empty block so unknown languages are still reported.
                highlight::SourceHighlighter::for_code(self.language_hint());
            }
            let lines = prefix_block_lines(vec![Line::default()], prefix, layout.width, layout.bg);
            return Some(DocumentRows::logical(lines, None));
        }
        let start = self.next_byte;
        let rest = &self.code[start..];
        let end = start + rest.find('\n').map_or(rest.len(), |at| at + 1);
        let index = self.line;
        let complete = self.code[start..end].ends_with('\n');
        self.next_byte = end;
        if complete {
            self.line += 1;
        }
        let entry = match (self.entry, cache) {
            (Some(id), Some(cache)) => cache.entry(id),
            _ => None,
        };
        let Some(entry) = entry else {
            // Uncached layouts, and layouts whose entry was evicted, highlight every line.
            self.entry = None;
            let line = self.highlight(start, end, None);
            let lines = prefix_block_lines(vec![line], prefix, layout.width, layout.bg);
            return Some(DocumentRows::logical(lines, None));
        };
        if complete && index < entry.lines.len() {
            if entry.has_line(start, &self.code[start..end]) {
                self.highlighter = None;
                return Some(entry.rows(index, prefix, layout));
            }
            // Another layout extended the entry with different lines; none of the later ones
            // were highlighted from this block's state.
            self.entry = None;
        }
        let line = self.highlight(start, end, Some(entry));
        let (lines, wrapped) = wrap_code_line(line.clone(), prefix, layout);
        if complete
            && entry.lines.len() == index
            && entry.source.len() == start
            && let Some(highlighter) = &self.highlighter
        {
            entry.push_line(&self.code[start..end], line, highlighter);
            if entry.lines.len() == self.line {
                let at = entry.layout(prefix, layout);
                entry.remember_rows(at, index, &lines, &wrapped, layout);
            }
        }
        Some(DocumentRows::logical(lines, Some(wrapped)))
    }

    /// Highlights `code[start..end]`, resuming from this layout's own state or the entry's.
    fn highlight(&mut self, start: usize, end: usize, entry: Option<&CodeEntry>) -> Line<'static> {
        let mut highlighter =
            self.highlighter.take().unwrap_or_else(|| self.highlighter_at(start, entry));
        let line = highlighter.line(&self.code[start..end], true).unwrap_or_default();
        self.highlighter = Some(highlighter);
        line
    }

    /// A highlighter in the state after `code[..start]`. The entry's state is used when it ends
    /// there; otherwise the leading lines are parsed again without styling them.
    fn highlighter_at(
        &self,
        start: usize,
        entry: Option<&CodeEntry>,
    ) -> highlight::SourceHighlighter {
        if let Some(snapshot) = entry
            .filter(|entry| entry.source.len() == start)
            .and_then(|entry| entry.resume.as_ref())
        {
            return highlight::SourceHighlighter::resume(snapshot);
        }
        let mut highlighter = highlight::SourceHighlighter::for_code(self.language_hint());
        for line in self.code[..start].split_inclusive('\n') {
            highlighter.line(line, false);
        }
        highlighter
    }
}

/// Render resolved events from the original document parse. Re-parsing a source slice would
/// lose reference definitions in other sections (or beyond the final visible block).
fn render_plain(run: &[&Node<'_>], layout: Layout<'_>, out: &mut Vec<Line<'static>>) {
    if layout.control.cancelled() {
        return;
    }
    let (Some(first), Some(last)) = (run.first(), run.last()) else {
        return;
    };
    let mut events = Vec::new();
    for node in run {
        node.append_events(layout.preserve_newlines, layout.control, &mut events);
    }
    if layout.control.cancelled() {
        return;
    }
    let fallback = &layout.source[first.range().start..last.range().end];
    out.extend(super::render_with_tui_markdown(fallback, events, layout.width, layout.bg));
}

/// Separates blocks with one blank row, never stacking blank rows.
fn push_gap(bg: Option<Color>, out: &mut Vec<Line<'static>>, previous_nonblank: bool) {
    if out.last().map_or(previous_nonblank, |line| {
        line.spans.iter().any(|span| !span.content.trim().is_empty())
    }) {
        out.push(
            Line::default().style(bg.map_or(Style::default(), |color| Style::default().bg(color))),
        );
    }
}

fn preserve_separator(
    source: &str,
    start: usize,
    bg: Option<Color>,
    out: &mut Vec<Line<'static>>,
    previous_nonblank: bool,
) {
    let blank_line_before =
        source[..start].rsplit('\n').take_while(|line| line.trim().is_empty()).take(2).count() == 2;
    if blank_line_before {
        push_gap(bg, out, previous_nonblank);
    }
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

fn inline_spans(node: &Node<'_>, style: Style, layout: Layout<'_>, spans: &mut Vec<Span<'static>>) {
    if layout.control.cancelled() {
        return;
    }
    let styles = MarkdownStyle;
    match node {
        Node::Block(tag, _, children) => {
            let outer_style = style;
            let style = match tag {
                Tag::Heading { level, .. } => style.patch(styles.heading(heading_level(*level))),
                Tag::Strong => style.add_modifier(Modifier::BOLD),
                Tag::Emphasis => style.add_modifier(Modifier::ITALIC),
                Tag::Subscript | Tag::Superscript => {
                    style.add_modifier(Modifier::DIM | Modifier::ITALIC)
                }
                Tag::Strikethrough => style.add_modifier(Modifier::CROSSED_OUT),
                Tag::Link { dest_url, .. } => {
                    crate::ui::hyperlink::tag_link_target(style.patch(styles.link()), dest_url)
                }
                Tag::Image { .. } => style.patch(styles.image_alt()),
                _ => style,
            };
            if matches!(tag, Tag::Image { .. }) {
                spans.push(Span::styled("[img] ", style));
            }
            for child in children {
                inline_spans(child, style, layout, spans);
            }
            if let Tag::Link { dest_url, .. } = tag {
                spans.push(Span::styled(" (", outer_style));
                spans.push(Span::styled(dest_url.to_string(), style));
                spans.push(Span::styled(")", outer_style));
            }
            if let Tag::Image { dest_url, .. } = tag
                && children.is_empty()
            {
                spans.push(Span::styled(dest_url.to_string(), style));
            }
        }
        Node::Inline(event, _) => {
            let (text, style) = match event {
                Event::Text(text) => (text.to_string(), style),
                Event::Code(text) => (text.to_string(), style.patch(styles.code())),
                Event::SoftBreak if layout.preserve_newlines => ("\n".to_owned(), style),
                Event::SoftBreak => (" ".to_owned(), style),
                Event::HardBreak => ("\n".to_owned(), style),
                Event::Html(text) | Event::InlineHtml(text) => {
                    (text.to_string(), style.patch(styles.html()))
                }
                Event::InlineMath(text) => (format!("${text}$"), style.patch(styles.math_inline())),
                Event::DisplayMath(text) => {
                    (format!("$${text}$$"), style.patch(styles.math_display()))
                }
                Event::FootnoteReference(text) => {
                    (format!("[{text}]"), style.patch(styles.footnote_ref()))
                }
                Event::Rule => ("---".to_owned(), style),
                _ => return,
            };
            spans.push(Span::styled(text, style));
        }
    }
}

fn prefix_lines(
    lines: Vec<Line<'static>>,
    prefix: &str,
    width: u16,
    bg: Option<Color>,
) -> Vec<Line<'static>> {
    let style = bg.map_or(Style::default(), |color| Style::default().bg(color));
    let mut out = Vec::new();
    for line in lines {
        let chunks = line
            .spans
            .into_iter()
            .map(|span| StyledChunk {
                text: span.content.into_owned(),
                style: line.style.patch(span.style).patch(style),
            })
            .collect::<Vec<_>>();
        let rows = wrap_styled_chunks_with_hanging_prefix(
            &[StyledChunk { text: prefix.to_owned(), style }],
            &chunks,
            usize::from(width),
            style,
        );
        out.extend(rows);
    }
    out
}

/// Code retains its leading whitespace.
fn prefix_block_lines(
    lines: Vec<Line<'static>>,
    prefix: &str,
    width: u16,
    bg: Option<Color>,
) -> Vec<Line<'static>> {
    let prefix_width = u16::try_from(display_width(prefix)).unwrap_or(u16::MAX);
    if prefix_width >= width {
        return prefix_lines(lines, prefix, width, bg);
    }
    let style = bg.map_or(Style::default(), |color| Style::default().bg(color));
    lines
        .into_iter()
        .flat_map(|line| split_line_at_width(line, usize::from(width - prefix_width)))
        .map(|mut line| {
            line.spans.insert(0, Span::styled(prefix.to_owned(), style));
            if let Some(color) = bg {
                line.style = line.style.bg(color);
                for span in &mut line.spans {
                    span.style = span.style.bg(color);
                }
            }
            line
        })
        .collect()
}
