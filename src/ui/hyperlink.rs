// SPDX-License-Identifier: Apache-2.0

//! Clickable terminal links via OSC 8.
//!
//! Ratatui cells cannot store URLs directly, so we tag linked text with a sentinel
//! `underline_color` (`Rgb(TAG, hi, lo)`) pointing into a URL table. [`HyperlinkBackend`]
//! strips that color before drawing and wraps each linked run in OSC 8 sequences.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use ratatui::backend::{Backend, ClearType, WindowSize};
use ratatui::buffer::Cell;
use ratatui::layout::{Position, Size};
use ratatui::style::{Color, Style};
use ratatui::text::Span;
use unicode_width::UnicodeWidthStr;

const TAG: u8 = 0xFE;
const MAX_LINKS: usize = u16::MAX as usize;
const PATH_CACHE_MAX_ENTRIES: usize = 4096;
const NEGATIVE_CACHE_TTL: Duration = Duration::from_secs(2);
const RETAINED_PATCHED_CAPACITY: usize = 4096;

#[derive(Default)]
struct Registry {
    ids: HashMap<Arc<str>, u16>,
    urls: Vec<Arc<str>>,
}

static HAS_LINKS: AtomicBool = AtomicBool::new(false);
static REGISTRY: Mutex<Option<Registry>> = Mutex::new(None);

const fn link_id_of(color: Color) -> Option<u16> {
    match color {
        Color::Rgb(TAG, hi, lo) => Some(u16::from_be_bytes([hi, lo])),
        _ => None,
    }
}

const fn has_link_tag(color: Option<Color>) -> bool {
    matches!(color, Some(Color::Rgb(TAG, _, _)))
}

fn intern(url: &str) -> Option<u16> {
    if url.is_empty() || url.chars().any(char::is_control) {
        return None;
    }
    let mut guard = REGISTRY.lock().ok()?;
    let registry = guard.get_or_insert_with(Registry::default);
    if let Some(&id) = registry.ids.get(url) {
        return Some(id);
    }
    if registry.urls.len() >= MAX_LINKS {
        return None;
    }
    let id = u16::try_from(registry.urls.len()).ok()?;
    let shared: Arc<str> = Arc::from(url);
    registry.urls.push(Arc::clone(&shared));
    registry.ids.insert(shared, id);
    HAS_LINKS.store(true, Ordering::Relaxed);
    Some(id)
}

pub(crate) const fn tag_with_id(style: Style, id: u16) -> Style {
    let [hi, lo] = id.to_be_bytes();
    style.underline_color(Color::Rgb(TAG, hi, lo))
}

fn tag(style: Style, url: &str) -> Style {
    match intern(url) {
        Some(id) => tag_with_id(style, id),
        None => style,
    }
}

/// Interns the clickable target of an explicit Markdown link destination.
pub(crate) fn intern_link_target(raw: &str) -> Option<u16> {
    intern(&resolve_link_target(raw)?)
}

/// Tags `style` with the target of `raw`, or leaves it unchanged when not clickable.
pub(crate) fn tag_link_target(style: Style, raw: &str) -> Style {
    match intern_link_target(raw) {
        Some(id) => tag_with_id(style, id),
        None => style,
    }
}

#[cfg(test)]
pub(crate) fn url_of_style(style: Style) -> Option<String> {
    let id = usize::from(link_id_of(style.underline_color?)?);
    REGISTRY.lock().ok()?.as_ref()?.urls.get(id).map(|url| String::from(&**url))
}

fn file_url(path: &Path) -> String {
    let mut url = String::from("file://");
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        encode_url_bytes(&mut url, path.as_os_str().as_bytes());
    }
    #[cfg(not(unix))]
    {
        // RFC 8089: drive-letter paths need a leading slash (`file:///C:/...`).
        let text = path.to_string_lossy().replace('\\', "/");
        if !text.starts_with('/') {
            url.push('/');
        }
        encode_url_bytes(&mut url, text.as_bytes());
    }
    url
}

fn encode_url_bytes(out: &mut String, bytes: &[u8]) {
    for &byte in bytes {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' | b':' => {
                out.push(char::from(byte));
            }
            _ => {
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
}

fn split_line_suffix(token: &str) -> (&str, &str) {
    let mut end = token.len();
    for _ in 0..2 {
        let head = &token[..end];
        match head.rfind(':') {
            Some(i)
                if i > 0
                    && !head[i + 1..].is_empty()
                    && head[i + 1..].bytes().all(|b| b.is_ascii_digit()) =>
            {
                end = i;
            }
            _ => break,
        }
    }
    (&token[..end], &token[end..])
}

struct CachedPath {
    path: Option<PathBuf>,
    checked_at: Instant,
}

static HOME_DIR: OnceLock<Option<PathBuf>> = OnceLock::new();

#[derive(Default)]
struct PathCache {
    entries: HashMap<String, CachedPath>,
    cwd: Option<(PathBuf, Instant)>,
}

impl PathCache {
    fn cwd(&mut self, now: Instant) -> Option<PathBuf> {
        if let Some((path, checked_at)) = &self.cwd
            && now.duration_since(*checked_at) < NEGATIVE_CACHE_TTL
        {
            return Some(path.clone());
        }
        let current = std::env::current_dir().ok()?;
        self.cwd = Some((current.clone(), now));
        Some(current)
    }
}

fn home_dir() -> Option<&'static Path> {
    HOME_DIR.get_or_init(dirs::home_dir).as_deref()
}

thread_local! {
    static PATH_CACHE: RefCell<PathCache> = RefCell::new(PathCache::default());
    static PATCHED_CELLS: RefCell<Vec<Cell>> = const { RefCell::new(Vec::new()) };
}

fn is_unlikely_path(raw: &str) -> bool {
    raw.is_empty()
        || raw.len() > 1024
        || matches!(raw, "." | ".." | "./" | "../")
        || raw.chars().any(char::is_control)
        || (!raw.contains('/')
            && !raw.starts_with('~')
            && raw.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
}

fn resolve_path(raw: &str) -> Option<PathBuf> {
    if is_unlikely_path(raw) {
        return None;
    }
    let now = Instant::now();
    let cached = PATH_CACHE.with(|cell| {
        let cache = cell.borrow();
        cache.entries.get(raw).and_then(|entry| match &entry.path {
            Some(path) => Some(Some(path.clone())),
            None if now.duration_since(entry.checked_at) < NEGATIVE_CACHE_TTL => Some(None),
            None => None,
        })
    });
    if let Some(hit) = cached {
        return hit;
    }

    let joined = if raw == "~" {
        home_dir()?.to_path_buf()
    } else if let Some(rest) = raw.strip_prefix("~/") {
        home_dir()?.join(rest)
    } else if raw.starts_with('/') {
        PathBuf::from(raw)
    } else {
        PATH_CACHE.with(|cell| cell.borrow_mut().cwd(now))?.join(raw)
    };

    let resolved = joined.exists().then(|| normalize(&joined));
    PATH_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if cache.entries.len() >= PATH_CACHE_MAX_ENTRIES {
            cache.entries.clear();
        }
        cache
            .entries
            .insert(raw.to_owned(), CachedPath { path: resolved.clone(), checked_at: now });
    });
    resolved
}

/// Drop `.` and fold `..` lexically; symlinks stay as written.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

const LEADING: &[char] = &['(', '[', '{', '<', '"', '\'', '`', '*', '_'];
const TRAILING: &[char] =
    &[')', ']', '}', '>', '"', '\'', '`', '*', '_', '.', ',', ';', ':', '!', '?'];

fn trim_trailing_token(mut core: &str) -> &str {
    while let Some(last) = core.chars().next_back() {
        let keep = match last {
            ')' => has_matching_open(core, b'(', b')'),
            ']' => has_matching_open(core, b'[', b']'),
            '}' => has_matching_open(core, b'{', b'}'),
            _ => !TRAILING.contains(&last),
        };
        if keep {
            break;
        }
        core = &core[..core.len() - last.len_utf8()];
    }
    core
}

fn has_matching_open(text: &str, open: u8, close: u8) -> bool {
    let opens = text.bytes().filter(|&b| b == open).count();
    let closes = text.bytes().filter(|&b| b == close).count();
    opens >= closes
}

fn token_url(token: &str) -> Option<String> {
    if token.len() < 2 {
        return None;
    }
    for scheme in ["http://", "https://", "file://", "mailto:"] {
        if let Some(rest) = token.strip_prefix(scheme) {
            return (!rest.is_empty()).then(|| token.to_owned());
        }
    }
    if !(token.contains('/') || token.contains('.') || token.starts_with('~')) {
        return None;
    }
    let (path, _) = split_line_suffix(token);
    resolve_path(path).map(|p| file_url(&p))
}

/// Resolves an explicit Markdown destination: safe schemes or an existing local path.
/// Unlike [`token_url`], bare names such as `LICENSE` qualify and `#fragment` is dropped.
fn resolve_link_target(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.chars().any(char::is_control) {
        return None;
    }
    for scheme in ["http://", "https://", "file://", "mailto:"] {
        if let Some(rest) = raw.strip_prefix(scheme) {
            return (!rest.is_empty()).then(|| raw.to_owned());
        }
    }
    let without_fragment = raw.split_once('#').map_or(raw, |(path, _)| path);
    let (path, _) = split_line_suffix(without_fragment);
    resolve_path(path).map(|p| file_url(&p))
}

fn may_contain_link(text: &str) -> bool {
    text.as_bytes().iter().any(|&b| matches!(b, b'/' | b'.' | b'~' | b':'))
}

pub(crate) fn linkify_spans(spans: Vec<Span<'static>>) -> Vec<Span<'static>> {
    let needs_scan = spans.iter().any(|span| {
        !has_link_tag(span.style.underline_color) && may_contain_link(span.content.as_ref())
    });
    if !needs_scan {
        return spans;
    }
    let mut out = Vec::with_capacity(spans.len());
    for span in spans {
        if has_link_tag(span.style.underline_color) || !may_contain_link(span.content.as_ref()) {
            out.push(span);
            continue;
        }
        linkify_span(span, &mut out);
    }
    out
}

fn linkify_span(span: Span<'static>, out: &mut Vec<Span<'static>>) {
    let text = span.content.as_ref();
    let mut plain_start = 0;
    let mut found = Vec::new();
    let mut pos = 0;
    while pos < text.len() {
        let rest = &text[pos..];
        let skipped = rest.len() - rest.trim_start().len();
        pos += skipped;
        if pos >= text.len() {
            break;
        }
        let token_end = text[pos..].find(char::is_whitespace).map_or(text.len(), |i| pos + i);
        let raw = &text[pos..token_end];
        let lead = raw.len() - raw.trim_start_matches(LEADING).len();
        let core = trim_trailing_token(&raw[lead..]);
        if let Some(url) = token_url(core) {
            let start = pos + lead;
            found.push((start, start + core.len(), url));
        }
        pos = token_end;
    }
    if found.is_empty() {
        out.push(span);
        return;
    }
    for (start, end, url) in found {
        if start > plain_start {
            out.push(Span::styled(text[plain_start..start].to_owned(), span.style));
        }
        out.push(Span::styled(text[start..end].to_owned(), tag(span.style, &url)));
        plain_start = end;
    }
    if plain_start < text.len() {
        out.push(Span::styled(text[plain_start..].to_owned(), span.style));
    }
}

fn cell_step(cell: &Cell) -> u16 {
    u16::try_from(cell.symbol().width().max(1)).unwrap_or(1)
}

fn patch_linked_cells(cells: &[(u16, u16, &Cell)], patched: &mut Vec<Cell>) {
    patched.clear();
    let guard = REGISTRY.lock().ok();
    let urls = guard.as_ref().and_then(|entry| entry.as_ref()).map(|reg| reg.urls.as_slice());

    for (i, &(x, y, orig)) in cells.iter().enumerate() {
        let Some(id) = link_id_of(orig.underline_color) else {
            continue;
        };
        let mut cell = orig.clone();
        cell.underline_color = Color::Reset;
        if let Some(url) = urls.and_then(|table| table.get(usize::from(id))) {
            let continues = i > 0
                && cells[i - 1].1 == y
                && link_id_of(cells[i - 1].2.underline_color) == Some(id)
                && cells[i - 1].0.saturating_add(cell_step(cells[i - 1].2)) == x;
            let continues_next = i + 1 < cells.len()
                && cells[i + 1].1 == y
                && link_id_of(cells[i + 1].2.underline_color) == Some(id)
                && x.saturating_add(cell_step(&cell)) == cells[i + 1].0;
            if !continues || !continues_next {
                let orig_sym = cell.symbol();
                let extra =
                    if continues { 0 } else { url.len() + 7 } + if continues_next { 0 } else { 7 };
                let mut symbol = String::with_capacity(orig_sym.len() + extra);
                if !continues {
                    symbol.push_str("\x1b]8;;");
                    symbol.push_str(url);
                    symbol.push_str("\x1b\\");
                }
                symbol.push_str(orig_sym);
                if !continues_next {
                    symbol.push_str("\x1b]8;;\x1b\\");
                }
                cell.set_symbol(&symbol);
            }
        }
        patched.push(cell);
    }
}

/// Terminal backend wrapper that translates tagged hyperlink cells into OSC 8 sequences.
pub(crate) struct HyperlinkBackend<B>(B);

impl<B> HyperlinkBackend<B> {
    pub(crate) const fn new(inner: B) -> Self {
        Self(inner)
    }
}

impl<B: Backend> Backend for HyperlinkBackend<B> {
    type Error = B::Error;

    fn draw<'a, I>(&mut self, content: I) -> Result<(), Self::Error>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        if !HAS_LINKS.load(Ordering::Relaxed) {
            return self.0.draw(content);
        }
        let cells: Vec<(u16, u16, &Cell)> = content.collect();
        if !cells.iter().any(|(_, _, cell)| link_id_of(cell.underline_color).is_some()) {
            return self.0.draw(cells.into_iter());
        }
        PATCHED_CELLS.with_borrow_mut(|patched| {
            patch_linked_cells(&cells, patched);
            let mut idx = 0usize;
            let result = self.0.draw(cells.iter().map(|&(x, y, cell)| {
                if link_id_of(cell.underline_color).is_some() {
                    let replacement = patched.get(idx).unwrap_or(cell);
                    idx += 1;
                    (x, y, replacement)
                } else {
                    (x, y, cell)
                }
            }));
            if patched.capacity() > RETAINED_PATCHED_CAPACITY {
                *patched = Vec::new();
            }
            result
        })
    }

    fn append_lines(&mut self, n: u16) -> Result<(), Self::Error> {
        self.0.append_lines(n)
    }

    fn hide_cursor(&mut self) -> Result<(), Self::Error> {
        self.0.hide_cursor()
    }

    fn show_cursor(&mut self) -> Result<(), Self::Error> {
        self.0.show_cursor()
    }

    fn get_cursor_position(&mut self) -> Result<Position, Self::Error> {
        self.0.get_cursor_position()
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> Result<(), Self::Error> {
        self.0.set_cursor_position(position)
    }

    fn clear(&mut self) -> Result<(), Self::Error> {
        self.0.clear()
    }

    fn clear_region(&mut self, clear_type: ClearType) -> Result<(), Self::Error> {
        self.0.clear_region(clear_type)
    }

    fn size(&self) -> Result<Size, Self::Error> {
        self.0.size()
    }

    fn window_size(&mut self) -> Result<WindowSize, Self::Error> {
        self.0.window_size()
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        self.0.flush()
    }

    fn scroll_region_up(
        &mut self,
        region: core::ops::Range<u16>,
        line_count: u16,
    ) -> Result<(), Self::Error> {
        self.0.scroll_region_up(region, line_count)
    }

    fn scroll_region_down(
        &mut self,
        region: core::ops::Range<u16>,
        line_count: u16,
    ) -> Result<(), Self::Error> {
        self.0.scroll_region_down(region, line_count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::CrosstermBackend;

    fn url_of(color: Color) -> Option<String> {
        let id = usize::from(link_id_of(color)?);
        REGISTRY.lock().ok()?.as_ref()?.urls.get(id).map(ToString::to_string)
    }

    #[test]
    fn link_target_accepts_safe_schemes_and_existing_paths() {
        for raw in ["https://a.test/x#frag", "http://a.test", "mailto:a@b.test", "file:///tmp/x"] {
            assert_eq!(resolve_link_target(raw).as_deref(), Some(raw));
        }
        for raw in
            ["Cargo.toml", "Cargo.toml:12:3", "Cargo.toml#L12", "Cargo.toml#L12-L20", "LICENSE"]
        {
            let url = resolve_link_target(raw).unwrap_or_default();
            assert!(
                url.starts_with("file://")
                    && (url.ends_with("/Cargo.toml") || url.ends_with("/LICENSE")),
                "{raw} -> {url}"
            );
        }
    }

    #[test]
    fn link_target_rejects_unsafe_or_missing() {
        for raw in [
            "#anchor",
            "/nope/missing.rs",
            "javascript:alert(1)",
            "a\x1b[0m",
            "https://a\x1bb",
            "",
            "https://",
        ] {
            assert_eq!(resolve_link_target(raw), None, "{raw:?}");
        }
        assert_eq!(resolve_link_target("a\u{1b}b"), None);
    }

    #[test]
    fn linkifies_existing_path_and_url() {
        let spans = linkify_spans(vec![Span::raw("see Cargo.toml, or https://example.com/a.")]);
        let texts: Vec<_> = spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(texts, ["see ", "Cargo.toml", ", or ", "https://example.com/a", "."]);
        assert!(spans[1].style.underline_color.is_some());
        assert!(spans[3].style.underline_color.is_some());
        assert!(spans[0].style.underline_color.is_none());
    }

    #[test]
    fn ignores_missing_paths_versions_and_dot_dirs() {
        let spans = linkify_spans(vec![Span::raw(
            "and/or /nope/does/not/exist 1.2.3 .. ./ plain https://",
        )]);
        assert_eq!(spans.len(), 1);
        assert!(spans[0].style.underline_color.is_none());
    }

    #[test]
    fn keeps_balanced_parentheses_in_urls() {
        let spans = linkify_spans(vec![Span::raw(
            "(see https://en.wikipedia.org/wiki/Rust_(programming_language)).",
        )]);
        let texts: Vec<_> = spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(
            texts,
            ["(see ", "https://en.wikipedia.org/wiki/Rust_(programming_language)", ")."]
        );
        let url = url_of(spans[1].style.underline_color.unwrap()).unwrap();
        assert_eq!(url, "https://en.wikipedia.org/wiki/Rust_(programming_language)");
    }

    #[test]
    fn line_suffix_kept_in_text_but_not_in_url() {
        let spans = linkify_spans(vec![Span::raw("Cargo.toml:12:3")]);
        assert_eq!(spans[0].content.as_ref(), "Cargo.toml:12:3");
        let url = url_of(spans[0].style.underline_color.unwrap()).unwrap();
        assert!(url.ends_with("/Cargo.toml"), "{url}");
    }

    #[test]
    fn rejects_control_chars_in_url() {
        assert!(intern("https://x\x1b]8;;evil").is_none());
    }

    #[test]
    fn hyperlink_backend_emits_osc8_for_runs_and_resets_underline_color() {
        use std::io::{self, Write};
        use std::rc::Rc;

        #[derive(Clone, Default)]
        struct SharedBuf(Rc<RefCell<Vec<u8>>>);
        impl Write for SharedBuf {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.0.borrow_mut().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let style = tag(Style::default(), "https://example.com");
        let mut a = Cell::new("a");
        a.set_style(style);
        let mut b = Cell::new("b");
        b.set_style(style);
        let mut c = Cell::new("c");
        c.set_style(style);
        let plain = Cell::new("x");

        let buf = SharedBuf::default();
        let mut backend = HyperlinkBackend::new(CrosstermBackend::new(buf.clone()));
        backend
            .draw([(0u16, 0u16, &a), (1, 0, &b), (2, 0, &c), (3, 0, &plain)].into_iter())
            .unwrap();
        let output = String::from_utf8(buf.0.borrow().clone()).unwrap();

        assert!(
            output.contains("\x1b]8;;https://example.com\x1b\\abc\x1b]8;;\x1b\\x"),
            "{output:?}"
        );
        assert!(!output.contains("58;2;254;"), "marker color must not leak: {output:?}");

        // Separated rows with the same URL must close row 0 and reopen row 1.
        buf.0.borrow_mut().clear();
        backend.draw([(0u16, 0u16, &a), (0, 1, &b)].into_iter()).unwrap();
        let multi_row = String::from_utf8(buf.0.borrow().clone()).unwrap();
        assert!(
            multi_row.contains("\x1b]8;;https://example.com\x1b\\a\x1b]8;;\x1b\\"),
            "{multi_row:?}"
        );
        assert!(
            multi_row.contains("\x1b]8;;https://example.com\x1b\\b\x1b]8;;\x1b\\"),
            "{multi_row:?}"
        );
    }
}
