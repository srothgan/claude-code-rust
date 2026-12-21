// SPDX-License-Identifier: Apache-2.0

//! Clickable terminal links via OSC 8.
//!
//! Ratatui cells cannot store URLs directly, so we tag linked text with a sentinel
//! `underline_color` (`Rgb(TAG, hi, lo)`) pointing into a URL table. [`HyperlinkBackend`]
//! strips that color before drawing and wraps each linked run in OSC 8 sequences.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use ratatui::backend::{Backend, ClearType, WindowSize};
use ratatui::buffer::{Buffer, Cell};
use ratatui::layout::{Position, Size};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

const TAG: u8 = 0xFE;
const MAX_LINKS: usize = u16::MAX as usize;
const SWEEP_MIN_THRESHOLD: usize = 512;
const BITSET_WORDS: usize = (u16::MAX as usize + 1) / 64;
const PATH_CACHE_MAX_ENTRIES: usize = 4096;
const NEGATIVE_CACHE_TTL: Duration = Duration::from_secs(2);
const RETAINED_PATCHED_CAPACITY: usize = 4096;

/// Compact bitmap of `u16` hyperlink IDs still referenced by live caches or buffers.
pub(crate) struct LiveLinkIds {
    bits: Vec<u64>,
}

impl LiveLinkIds {
    pub(crate) fn new() -> Self {
        Self { bits: vec![0u64; BITSET_WORDS] }
    }

    pub(crate) fn mark(&mut self, id: u16) {
        let idx = usize::from(id);
        if let Some(word) = self.bits.get_mut(idx >> 6) {
            *word |= 1u64 << (idx & 63);
        }
    }

    pub(crate) fn contains(&self, id: u16) -> bool {
        let idx = usize::from(id);
        self.bits.get(idx >> 6).is_some_and(|word| (word & (1u64 << (idx & 63))) != 0)
    }

    pub(crate) fn mark_color(&mut self, color: Option<Color>) {
        if let Some(id) = color.and_then(link_id_of) {
            self.mark(id);
        }
    }

    pub(crate) fn mark_span(&mut self, span: &Span<'_>) {
        self.mark_color(span.style.underline_color);
    }

    pub(crate) fn mark_lines(&mut self, lines: &[Line<'_>]) {
        for line in lines {
            self.mark_color(line.style.underline_color);
            for span in &line.spans {
                self.mark_span(span);
            }
        }
    }

    pub(crate) fn mark_ids(&mut self, ids: &[u16]) {
        for &id in ids {
            self.mark(id);
        }
    }
}

struct Registry {
    ids: HashMap<Arc<str>, u16>,
    slots: Vec<Option<Arc<str>>>,
    free: VecDeque<u16>,
    next_sweep_at: usize,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            ids: HashMap::new(),
            slots: Vec::new(),
            free: VecDeque::new(),
            next_sweep_at: SWEEP_MIN_THRESHOLD,
        }
    }
}

impl Registry {
    fn intern(&mut self, url: &str) -> Option<u16> {
        if url.is_empty() || url.chars().any(char::is_control) {
            return None;
        }
        if let Some(&id) = self.ids.get(url) {
            return Some(id);
        }
        let shared: Arc<str> = Arc::from(url);
        let id = if let Some(id) = self.free.pop_front() {
            let slot = self.slots.get_mut(usize::from(id))?;
            *slot = Some(Arc::clone(&shared));
            id
        } else {
            if self.slots.len() >= MAX_LINKS {
                return None;
            }
            let id = u16::try_from(self.slots.len()).ok()?;
            self.slots.push(Some(Arc::clone(&shared)));
            id
        };
        self.ids.insert(shared, id);
        Some(id)
    }

    fn get(&self, id: u16) -> Option<&str> {
        self.slots.get(usize::from(id)).and_then(Option::as_deref)
    }

    fn needs_sweep(&self) -> bool {
        self.ids.len() >= self.next_sweep_at
    }

    fn sweep_unused(&mut self, live: &LiveLinkIds) -> usize {
        let mut removed = 0usize;
        for (idx, slot) in self.slots.iter_mut().enumerate() {
            let Ok(id) = u16::try_from(idx) else {
                continue;
            };
            if live.contains(id) {
                continue;
            }
            if let Some(url) = slot.take() {
                self.ids.remove(&url);
                self.free.push_back(id);
                removed += 1;
            }
        }
        if self.ids.is_empty() {
            self.slots.clear();
            self.free.clear();
        }
        self.next_sweep_at = self.ids.len().saturating_mul(2).clamp(SWEEP_MIN_THRESHOLD, MAX_LINKS);
        removed
    }
}

static HAS_LINKS: AtomicBool = AtomicBool::new(false);
static SWEEP_NEEDED: AtomicBool = AtomicBool::new(false);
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

pub(crate) fn has_links() -> bool {
    HAS_LINKS.load(Ordering::Relaxed)
}

pub(crate) fn needs_sweep() -> bool {
    SWEEP_NEEDED.load(Ordering::Relaxed)
}

pub(crate) fn collect_line_link_ids(lines: &[Line<'_>], out: &mut Vec<u16>) {
    out.clear();
    for line in lines {
        if let Some(id) = line.style.underline_color.and_then(link_id_of) {
            out.push(id);
        }
        for span in &line.spans {
            if let Some(id) = span.style.underline_color.and_then(link_id_of) {
                out.push(id);
            }
        }
    }
}

pub(crate) fn collect_buffer_link_ids(buf: &Buffer, out: &mut Vec<u16>) {
    out.clear();
    for cell in buf.content() {
        if let Some(id) = link_id_of(cell.underline_color) {
            out.push(id);
        }
    }
}

/// Drops registry entries not present in `live` and recycles their `u16` IDs.
pub(crate) fn sweep_unused(live: &LiveLinkIds) -> usize {
    let Ok(mut guard) = REGISTRY.lock() else {
        return 0;
    };
    let removed = guard.as_mut().map_or(0, |registry| registry.sweep_unused(live));
    SWEEP_NEEDED.store(false, Ordering::Relaxed);
    removed
}

fn intern(url: &str) -> Option<u16> {
    if url.is_empty() || url.chars().any(char::is_control) {
        return None;
    }
    let mut guard = REGISTRY.lock().ok()?;
    let registry = guard.get_or_insert_with(Registry::default);
    let Some(id) = registry.intern(url) else {
        SWEEP_NEEDED.store(true, Ordering::Relaxed);
        return None;
    };
    HAS_LINKS.store(true, Ordering::Relaxed);
    if registry.needs_sweep() {
        SWEEP_NEEDED.store(true, Ordering::Relaxed);
    }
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
    let id = link_id_of(style.underline_color?)?;
    REGISTRY.lock().ok()?.as_ref()?.get(id).map(str::to_owned)
}

#[cfg(any(not(unix), test))]
fn windows_file_url(path_str: &str) -> String {
    // `std::fs::canonicalize` on Windows returns verbatim paths (`\\?\C:\...`).
    let stripped = path_str.strip_prefix(r"\\?\").unwrap_or(path_str);
    let normalized = stripped.replace('\\', "/");
    let normalized = normalized.strip_prefix("//?/").unwrap_or(&normalized);
    let mut url = String::from("file://");
    // RFC 8089: drive-letter paths need a leading slash (`file:///C:/...`).
    if !normalized.starts_with('/') {
        url.push('/');
    }
    encode_url_bytes(&mut url, normalized.as_bytes());
    url
}

fn file_url(path: &Path) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let mut url = String::from("file://");
        encode_url_bytes(&mut url, path.as_os_str().as_bytes());
        url
    }
    #[cfg(not(unix))]
    {
        windows_file_url(&path.to_string_lossy())
    }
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

fn is_network_or_device_path_str(raw: &str) -> bool {
    matches!(raw.as_bytes(), [b'\\' | b'/', b'\\' | b'/', ..])
}

fn is_network_or_device_path(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        matches!(
            path.components().next(),
            Some(Component::Prefix(prefix))
                if matches!(
                    prefix.kind(),
                    Prefix::UNC(..)
                        | Prefix::VerbatimUNC(..)
                        | Prefix::DeviceNS(..)
                        | Prefix::Verbatim(..)
                )
        )
    }
    #[cfg(not(windows))]
    {
        path.to_str().is_some_and(is_network_or_device_path_str)
    }
}

fn is_unlikely_path(raw: &str) -> bool {
    raw.is_empty()
        || raw.len() > 1024
        || matches!(raw, "." | ".." | "./" | "../")
        || is_network_or_device_path_str(raw)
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
        if is_network_or_device_path_str(rest) {
            return None;
        }
        home_dir()?.join(rest)
    } else if raw.starts_with('/') {
        PathBuf::from(raw)
    } else {
        PATH_CACHE.with(|cell| cell.borrow_mut().cwd(now))?.join(raw)
    };

    if is_network_or_device_path(&joined) {
        return None;
    }

    let resolved =
        std::fs::canonicalize(&joined).ok().filter(|path| !is_network_or_device_path(path));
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

const LEADING: &[char] = &['(', '[', '{', '<', '"', '\'', '`', '*', '_'];
const TRAILING: &[char] =
    &[')', ']', '}', '>', '"', '\'', '`', '*', '_', '.', ',', ';', ':', '!', '?'];

#[derive(Default)]
struct BracketCounts {
    open_paren: usize,
    close_paren: usize,
    open_bracket: usize,
    close_bracket: usize,
    open_brace: usize,
    close_brace: usize,
}

impl BracketCounts {
    fn count(text: &str) -> Self {
        let mut counts = Self::default();
        for &byte in text.as_bytes() {
            match byte {
                b'(' => counts.open_paren += 1,
                b')' => counts.close_paren += 1,
                b'[' => counts.open_bracket += 1,
                b']' => counts.close_bracket += 1,
                b'{' => counts.open_brace += 1,
                b'}' => counts.close_brace += 1,
                _ => {}
            }
        }
        counts
    }

    fn trim_closing(&mut self, ch: char) -> bool {
        let (opens, closes) = match ch {
            ')' => (self.open_paren, &mut self.close_paren),
            ']' => (self.open_bracket, &mut self.close_bracket),
            '}' => (self.open_brace, &mut self.close_brace),
            _ => return false,
        };
        if opens >= *closes {
            return false;
        }
        *closes = closes.saturating_sub(1);
        true
    }
}

fn trim_trailing_token(mut core: &str) -> &str {
    let mut counts: Option<BracketCounts> = None;
    while let Some(last) = core.chars().next_back() {
        let trim = match last {
            ')' | ']' | '}' => {
                counts.get_or_insert_with(|| BracketCounts::count(core)).trim_closing(last)
            }
            _ => TRAILING.contains(&last),
        };
        if !trim {
            break;
        }
        core = &core[..core.len() - last.len_utf8()];
    }
    core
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
    let registry = guard.as_ref().and_then(|entry| entry.as_ref());

    for (i, &(x, y, orig)) in cells.iter().enumerate() {
        let Some(id) = link_id_of(orig.underline_color) else {
            continue;
        };
        let mut cell = orig.clone();
        cell.underline_color = Color::Reset;
        if let Some(url) = registry.and_then(|reg| reg.get(id)) {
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
        let id = link_id_of(color)?;
        REGISTRY.lock().ok()?.as_ref()?.get(id).map(str::to_owned)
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

    #[test]
    fn excludes_unc_and_network_paths_from_filesystem_checks() {
        for raw in [
            r"\\server\share\file.txt",
            "//server/share/file.txt",
            r"\\?\UNC\server\share\file.txt",
            r"\\.\pipe\claude",
            r"\/server\share\file.txt",
            r"/\server/share/file.txt",
            r"~/\\server\share\file.txt",
        ] {
            assert_eq!(resolve_path(raw), None, "resolve_path({raw:?})");
            assert_eq!(token_url(raw), None, "token_url({raw:?})");
            assert_eq!(resolve_link_target(raw), None, "resolve_link_target({raw:?})");
            let spans = linkify_spans(vec![Span::raw(format!("see {raw} now"))]);
            assert!(
                spans.iter().all(|span| span.style.underline_color.is_none()),
                "network path must not be linkified: {raw:?}"
            );
        }
        assert!(is_network_or_device_path(Path::new(r"\\server\share\file.txt")));
        assert!(is_network_or_device_path(Path::new("//server/share/file.txt")));
    }

    #[test]
    fn trims_mixed_and_pathological_trailing_brackets_in_linear_time() {
        for (input, expected) in [
            (
                "https://en.wikipedia.org/wiki/Rust_(programming_language)).)",
                "https://en.wikipedia.org/wiki/Rust_(programming_language)",
            ),
            ("https://a.test/x[0]]]", "https://a.test/x[0]"),
            ("https://a.test/x{1}}}", "https://a.test/x{1}"),
            ("https://a.test/x([0])]).", "https://a.test/x([0])"),
            ("https://a.test/x))))", "https://a.test/x"),
        ] {
            assert_eq!(trim_trailing_token(input), expected, "{input}");
        }

        // Quadratic rescanning over 60,000 trailing brackets would take seconds;
        // single-pass counting finishes in sub-millisecond time.
        let pathological = format!("https://example.com/path{}", ")]}".repeat(20_000));
        assert_eq!(trim_trailing_token(&pathological), "https://example.com/path");
        let spans = linkify_spans(vec![Span::raw(pathological)]);
        assert_eq!(spans[0].content.as_ref(), "https://example.com/path");
        assert_eq!(
            url_of(spans[0].style.underline_color.unwrap()).as_deref(),
            Some("https://example.com/path")
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlink_parent_traversal_preserves_filesystem_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let real_sub = dir.path().join("real").join("sub");
        std::fs::create_dir_all(&real_sub).unwrap();
        let real_sibling = dir.path().join("real").join("sibling.txt");
        std::fs::write(&real_sibling, "real").unwrap();
        // Decoy at tempdir root: lexical `..` folding would wrongly resolve here.
        let decoy_sibling = dir.path().join("sibling.txt");
        std::fs::write(&decoy_sibling, "decoy").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real_sub, &link).unwrap();

        let raw = format!("{}/../sibling.txt", link.display());
        let expected_path = std::fs::canonicalize(&real_sibling).unwrap();
        let expected_url = file_url(&expected_path);

        assert_eq!(resolve_path(&raw), Some(expected_path));
        assert_eq!(resolve_link_target(&raw).as_deref(), Some(expected_url.as_str()));

        let spans = linkify_spans(vec![Span::raw(raw)]);
        let url = url_of(spans[0].style.underline_color.unwrap()).unwrap();
        assert_eq!(url, expected_url);
        assert_ne!(url, file_url(&std::fs::canonicalize(&decoy_sibling).unwrap()));
    }

    #[test]
    fn windows_file_url_strips_verbatim_prefix() {
        assert_eq!(
            windows_file_url(r"\\?\C:\Users\alice\Cargo.toml"),
            "file:///C:/Users/alice/Cargo.toml"
        );
        assert_eq!(windows_file_url(r"\\?\C:\My Folder\a.txt"), "file:///C:/My%20Folder/a.txt");
        assert_eq!(
            windows_file_url(r"C:\Users\alice\Cargo.toml"),
            "file:///C:/Users/alice/Cargo.toml"
        );
    }

    #[test]
    fn registry_sweep_reclaims_unused_streaming_partials_and_preserves_live_ids() {
        let mut reg = Registry::default();
        let kept_id = reg.intern("https://kept.example/doc").unwrap();
        let mut partial_ids = Vec::new();
        for i in 0..600 {
            partial_ids.push(reg.intern(&format!("https://stream.example/{i}")).unwrap());
        }
        assert!(reg.needs_sweep());
        let final_id = *partial_ids.last().unwrap();

        let mut live = LiveLinkIds::new();
        live.mark(kept_id);
        live.mark(final_id);
        let removed = reg.sweep_unused(&live);

        assert_eq!(removed, 599);
        assert_eq!(reg.ids.len(), 2);
        assert_eq!(reg.get(kept_id), Some("https://kept.example/doc"));
        assert_eq!(reg.get(final_id), Some("https://stream.example/599"));
        assert_eq!(reg.get(partial_ids[0]), None);

        let slots_before = reg.slots.len();
        let recycled = reg.intern("https://fresh.example/next").unwrap();
        assert_eq!(reg.slots.len(), slots_before, "sweep should recycle freed slots");
        assert_eq!(reg.get(recycled), Some("https://fresh.example/next"));
        assert_eq!(reg.get(kept_id), Some("https://kept.example/doc"));
    }

    #[test]
    fn registry_reuses_freed_slots_past_u16_capacity() {
        let mut reg = Registry::default();
        let pinned_id = reg.intern("https://pinned.example/keep").unwrap();

        let mut live = LiveLinkIds::new();
        live.mark(pinned_id);

        // Intern 80,000 unique URLs across two waves (> u16::MAX = 65,535).
        for wave in 0..2 {
            for i in 0..40_000 {
                let url = format!("https://wave-{wave}.example/{i}");
                let id =
                    reg.intern(&url).expect("freed slots keep interning working past u16::MAX");
                assert_eq!(reg.get(id), Some(url.as_str()));
            }
            let removed = reg.sweep_unused(&live);
            assert_eq!(removed, 40_000);
            assert_eq!(reg.ids.len(), 1);
            assert_eq!(reg.get(pinned_id), Some("https://pinned.example/keep"));
        }

        let after_id = reg.intern("https://after-limit.example/ok").unwrap();
        assert_eq!(reg.get(after_id), Some("https://after-limit.example/ok"));
        assert_eq!(reg.get(pinned_id), Some("https://pinned.example/keep"));
    }
}
