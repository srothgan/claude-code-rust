// SPDX-License-Identifier: Apache-2.0

use crate::app::App;
use ignore::{IncrementalIgnore, WalkBuilder};
use nucleo::pattern::{CaseMatching, Normalization};
use nucleo::{Config as NucleoConfig, Injector, Nucleo, Utf32String};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering};
use std::sync::mpsc::{
    self, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError, TrySendError,
};
use std::time::{Duration, Instant};

const SCAN_BATCH_SIZE: usize = 256;
const EVENT_QUEUE_CAPACITY: usize = 8;
const MATCHER_INDEX_QUEUE_CAPACITY: usize = 512;
const WATCH_EVENT_QUEUE_CAPACITY: usize = 256;
const EVENT_DRAIN_COUNT_BUDGET: usize = 64;
const EVENT_DRAIN_TIME_BUDGET: Duration = Duration::from_millis(2);
pub(crate) const MAX_INDEX_ENTRIES: usize = 100_000;
/// Idle wait between cancellation checks. Events wake the watcher immediately;
/// this only bounds how long a superseded watcher outlives its generation.
const WATCH_POLL_INTERVAL: Duration = Duration::from_millis(500);
const WATCH_DEBOUNCE_INTERVAL: Duration = Duration::from_millis(50);
/// Minimum spacing between full rescans requested by the watcher. Bursts of
/// rebuild requests coalesce into one rescan once this has elapsed.
const MIN_RESCAN_INTERVAL: Duration = Duration::from_secs(1);
const MAX_CANDIDATES: usize = 50;
const MENTION_RANK_WINDOW: usize = 1_000;
const NUCLEO_COLUMNS: u32 = 1;
const NUCLEO_QUERY_TICK_MS: u64 = 10;

#[derive(Clone, Debug)]
pub struct FileCandidate {
    pub rel_path: String,
    pub rel_path_lower: String,
    pub basename_lower: String,
    pub depth: usize,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FileIndexStatus {
    #[default]
    NotStarted,
    Scanning,
    Complete,
    Limited,
}

impl FileIndexStatus {
    #[must_use]
    pub const fn is_finished(self) -> bool {
        matches!(self, Self::Complete | Self::Limited)
    }

    #[must_use]
    pub const fn is_limited(self) -> bool {
        matches!(self, Self::Limited)
    }
}

#[derive(Default)]
pub struct FileIndexState {
    pub root: Option<PathBuf>,
    pub respect_gitignore: bool,
    pub generation: u64,
    pub index_version: u64,
    pub entries: BTreeMap<String, FileCandidate>,
    /// Entries a running rescan has not found again yet. They stay searchable
    /// until it ends and do not count towards `MAX_INDEX_ENTRIES`.
    unconfirmed: HashSet<String>,
    /// The newest match shown and the query it answers.
    last_match: Option<(String, Vec<FileCandidate>)>,
    pub status: FileIndexStatus,
    scan_overrides: ScanOverrides,
    pub scan: Option<FileIndexScanHandle>,
    pub watch: Option<FileIndexWatchHandle>,
    pub matcher: Option<FileIndexMatcherHandle>,
    /// A session was installed and its index has not started yet.
    start_pending: bool,
    /// The watcher lost events and a rescan is owed once throttling allows it.
    rebuild_pending: bool,
    pub(crate) last_scan_started_at: Option<Instant>,
}

/// What became of a path offered to the index.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Admission {
    Added,
    Known,
    Full,
}

impl FileIndexState {
    fn admit(&mut self, candidate: &FileCandidate) -> Admission {
        let known = self.entries.contains_key(&candidate.rel_path);
        let unconfirmed = self.unconfirmed.contains(&candidate.rel_path);
        if known && !unconfirmed {
            return Admission::Known;
        }
        if self.entries.len() - self.unconfirmed.len() >= MAX_INDEX_ENTRIES {
            return Admission::Full;
        }
        if known {
            self.unconfirmed.remove(&candidate.rel_path);
            return Admission::Known;
        }
        self.entries.insert(candidate.rel_path.clone(), candidate.clone());
        Admission::Added
    }

    /// Applies a watcher change. Returns `false` when the index is full.
    fn apply_change(&mut self, change: &FileIndexChange) -> bool {
        match change {
            FileIndexChange::Upsert(candidate) => {
                return self.admit(candidate) != Admission::Full;
            }
            FileIndexChange::RemoveExact { rel_path } => {
                self.entries.remove(rel_path);
                self.unconfirmed.remove(rel_path);
            }
            FileIndexChange::RemovePrefix { rel_prefix } => {
                self.entries.retain(|path, _| !path.starts_with(rel_prefix));
                self.unconfirmed.retain(|path| !path.starts_with(rel_prefix));
            }
        }
        true
    }

    pub(crate) fn remember_match(&mut self, query: &str, candidates: &[FileCandidate]) {
        self.last_match = Some((query.to_owned(), candidates.to_vec()));
    }

    /// The rows last shown for `query` that are still indexed.
    pub(crate) fn recall_match(&self, query: &str) -> Vec<FileCandidate> {
        self.last_match
            .iter()
            .filter(|(last_query, _)| last_query == query)
            .flat_map(|(_, candidates)| candidates)
            .filter(|candidate| self.entries.contains_key(&candidate.rel_path))
            .cloned()
            .collect()
    }
}

pub struct FileIndexScanHandle {
    cancel: Arc<AtomicBool>,
}

pub struct FileIndexWatchHandle {
    cancel: Arc<AtomicBool>,
    /// Generation stamped on watcher events, advanced by rescans that keep the
    /// watcher running.
    generation: Arc<AtomicU64>,
}

pub struct FileIndexMatcherHandle {
    index_tx: SyncSender<FileIndexMatcherCommand>,
    query_tx: Sender<MentionMatchRequest>,
    // Declared after both senders so it drops last: the final wake lets the
    // parked matcher observe the disconnect and exit.
    waker: MatcherWaker,
}

/// Wakes the parked matcher thread after a send. Park tokens are sticky, so a
/// wake that arrives before the matcher parks is not lost.
struct MatcherWaker(Option<std::thread::Thread>);

impl MatcherWaker {
    fn wake(&self) {
        if let Some(thread) = &self.0 {
            thread.unpark();
        }
    }
}

impl Drop for MatcherWaker {
    fn drop(&mut self) {
        self.wake();
    }
}

#[derive(Clone, Copy, Default)]
struct EventApplyStats {
    index_changed: bool,
    mention_changed: bool,
    scan_entries: usize,
    fs_changes: usize,
    rebuilds: usize,
    scan_finished: bool,
    match_results: usize,
}

impl EventApplyStats {
    fn merge(&mut self, other: Self) {
        self.index_changed |= other.index_changed;
        self.mention_changed |= other.mention_changed;
        self.scan_entries += other.scan_entries;
        self.fs_changes += other.fs_changes;
        self.rebuilds += other.rebuilds;
        self.scan_finished |= other.scan_finished;
        self.match_results += other.match_results;
    }
}

fn elapsed_ms(started_at: Instant) -> u128 {
    started_at.elapsed().as_millis()
}

#[derive(Clone)]
pub enum FileIndexChange {
    Upsert(FileCandidate),
    RemoveExact { rel_path: String },
    RemovePrefix { rel_prefix: String },
}

pub enum FileIndexEvent {
    ScanBatch { generation: u64, entries: Vec<FileCandidate> },
    ScanFinished { generation: u64, limited: bool },
    FsBatch { generation: u64, changes: Vec<FileIndexChange> },
    RebuildRequested { generation: u64 },
    MatchResult(MentionMatchResult),
}

#[derive(Clone, Debug)]
pub struct MentionMatchRequest {
    pub generation: u64,
    pub index_version: u64,
    pub sequence: u64,
    pub query: String,
}

#[derive(Clone, Debug)]
pub struct MentionMatchResult {
    pub generation: u64,
    pub index_version: u64,
    pub sequence: u64,
    pub query: String,
    pub candidates: Vec<FileCandidate>,
    pub status: FileIndexStatus,
}

enum FileIndexMatcherCommand {
    Reset {
        generation: u64,
        index_version: u64,
        entries: Vec<FileCandidate>,
        status: FileIndexStatus,
    },
    /// Keeps the entries and accepts the changes of the rescan `generation`.
    Rescan {
        generation: u64,
        index_version: u64,
    },
    ScanBatch {
        generation: u64,
        index_version: u64,
        entries: Vec<FileCandidate>,
    },
    ScanFinished {
        generation: u64,
        index_version: u64,
        status: FileIndexStatus,
    },
    FsBatch {
        generation: u64,
        index_version: u64,
        changes: Vec<FileIndexChange>,
    },
}

#[derive(Default)]
struct ScanOverrides {
    exact_paths: BTreeSet<String>,
    blocked_prefixes: Vec<String>,
}

impl Drop for FileIndexScanHandle {
    fn drop(&mut self) {
        self.cancel.store(true, AtomicOrdering::Relaxed);
    }
}

impl Drop for FileIndexWatchHandle {
    fn drop(&mut self) {
        self.cancel.store(true, AtomicOrdering::Relaxed);
    }
}

pub fn reset(app: &mut App) {
    app.file_index.generation = app.file_index.generation.saturating_add(1);
    app.file_index.index_version = 0;
    app.file_index.root = None;
    app.file_index.respect_gitignore = app.config.respect_gitignore_effective();
    app.file_index.entries.clear();
    app.file_index.unconfirmed.clear();
    app.file_index.last_match = None;
    app.file_index.status = FileIndexStatus::NotStarted;
    app.file_index.scan_overrides = ScanOverrides::default();
    app.file_index.scan = None;
    app.file_index.watch = None;
    app.file_index.matcher = None;
    app.file_index.start_pending = false;
    app.file_index.rebuild_pending = false;
}

/// Drops the index of the previous session and owes the installed one a fresh
/// index, which `start_when_due` starts.
pub(crate) fn request_start(app: &mut App) {
    reset(app);
    app.file_index.start_pending = true;
}

/// Starts an owed index unless the welcome animation is still playing. Indexing
/// a huge folder competes with the UI for the disk and drops frames, so it
/// waits for the animation, but never for longer than the first mention.
pub(crate) fn start_when_due(app: &mut App, animation_live: bool) {
    if app.file_index.start_pending && (!animation_live || app.mention.is_some()) {
        restart(app);
    }
}

/// Reindexes under a changed ignore policy. An index that is still owed reads
/// the policy when it starts.
pub(crate) fn ignore_policy_changed(app: &mut App) {
    if !app.file_index.start_pending {
        restart(app);
    }
}

/// Sends file index events from worker threads and wakes the UI loop, which would otherwise
/// see them only on its next tick.
#[derive(Clone)]
pub(crate) struct FileIndexEventSender {
    tx: SyncSender<FileIndexEvent>,
    wake: Arc<tokio::sync::Notify>,
}

impl FileIndexEventSender {
    pub(crate) fn send(
        &self,
        event: FileIndexEvent,
    ) -> Result<(), mpsc::SendError<FileIndexEvent>> {
        self.tx.send(event)?;
        self.wake.notify_one();
        Ok(())
    }

    /// Resolves once an event was sent, or a drain left events queued, since the last wait.
    pub(crate) async fn woken(&self) {
        self.wake.notified().await;
    }
}

#[must_use]
pub(crate) fn event_channel() -> (FileIndexEventSender, Receiver<FileIndexEvent>) {
    event_channel_with_capacity(EVENT_QUEUE_CAPACITY)
}

fn event_channel_with_capacity(
    capacity: usize,
) -> (FileIndexEventSender, Receiver<FileIndexEvent>) {
    let (tx, rx) = mpsc::sync_channel(capacity);
    (FileIndexEventSender { tx, wake: Arc::new(tokio::sync::Notify::new()) }, rx)
}

pub fn restart(app: &mut App) {
    let previous_root = app.file_index.root.clone();
    let previous_entries = app.file_index.entries.len();
    let previous_generation = app.file_index.generation;
    reset(app);
    let root = PathBuf::from(&app.cwd_raw);
    let generation = app.file_index.generation;
    let respect_gitignore = app.config.respect_gitignore_effective();
    tracing::info!(
        target: crate::logging::targets::APP_FILE_INDEX,
        event_name = "file_index_restart",
        message = "file index restart requested",
        previous_generation,
        generation,
        previous_root = %previous_root
            .as_ref()
            .map_or_else(|| "<none>".to_owned(), |root| root.display().to_string()),
        root = %root.display(),
        previous_entries,
        respect_gitignore,
    );
    app.file_index.root = Some(root.clone());
    app.file_index.respect_gitignore = respect_gitignore;
    app.file_index.status = FileIndexStatus::Scanning;
    app.file_index.scan_overrides = ScanOverrides::default();
    app.file_index.last_scan_started_at = Some(Instant::now());
    app.file_index.matcher = Some(spawn_matcher(generation, app.file_index_event_tx.clone()));
    send_matcher_command(
        app,
        FileIndexMatcherCommand::Reset {
            generation,
            index_version: app.file_index.index_version,
            entries: Vec::new(),
            status: FileIndexStatus::Scanning,
        },
    );
    app.file_index.scan = Some(spawn_scan(
        root.clone(),
        generation,
        respect_gitignore,
        app.file_index_event_tx.clone(),
    ));
    app.file_index.watch =
        Some(spawn_watch(&root, generation, respect_gitignore, app.file_index_event_tx.clone()));
}

/// Rescans after the watcher lost events or the ignore rules changed. The
/// watcher, the matcher and the current entries stay in use; `finish_index`
/// drops the entries the scan did not find again.
fn rescan(app: &mut App) {
    app.file_index.rebuild_pending = false;
    let Some(root) = app.file_index.root.clone() else {
        return;
    };
    let previous_generation = app.file_index.generation;
    let generation = previous_generation.saturating_add(1);
    if let Some(watch) = app.file_index.watch.as_ref() {
        watch.generation.store(generation, AtomicOrdering::Relaxed);
    }
    app.file_index.generation = generation;
    app.file_index.unconfirmed = app.file_index.entries.keys().cloned().collect();
    app.file_index.status = FileIndexStatus::Scanning;
    app.file_index.scan_overrides = ScanOverrides::default();
    app.file_index.last_scan_started_at = Some(Instant::now());
    tracing::info!(
        target: crate::logging::targets::APP_FILE_INDEX,
        event_name = "file_index_rescan",
        message = "file index rescan started",
        previous_generation,
        generation,
        root = %root.display(),
        previous_entries = app.file_index.entries.len(),
    );
    let index_version = bump_index_version(app);
    send_matcher_command(app, FileIndexMatcherCommand::Rescan { generation, index_version });
    let respect_gitignore = app.file_index.respect_gitignore;
    app.file_index.scan =
        Some(spawn_scan(root, generation, respect_gitignore, app.file_index_event_tx.clone()));
}

/// Runs an owed rescan once the previous scan has finished and at least
/// `MIN_RESCAN_INTERVAL` has passed since it started, so a scan always
/// completes and a stream of requests costs at most one scan per interval.
fn run_pending_rescan(app: &mut App) -> EventApplyStats {
    let due = app
        .file_index
        .last_scan_started_at
        .is_none_or(|started| started.elapsed() >= MIN_RESCAN_INTERVAL);
    if !app.file_index.rebuild_pending || app.file_index.scan.is_some() || !due {
        return EventApplyStats::default();
    }
    rescan(app);
    EventApplyStats { index_changed: true, rebuilds: 1, ..EventApplyStats::default() }
}

pub fn request_match(app: &mut App, request: MentionMatchRequest) {
    ensure_matcher(app);
    if let Some(matcher) = app.file_index.matcher.as_ref()
        && matcher.query_tx.send(request).inspect(|()| matcher.waker.wake()).is_err()
    {
        tracing::debug!(
            target: crate::logging::targets::APP_FILE_INDEX,
            event_name = "file_index_matcher_send_failed",
            message = "file index matcher query send failed",
            generation = app.file_index.generation,
        );
    }
}

pub fn drain_events(app: &mut App) {
    let started_at = Instant::now();
    let mut handled = 0;
    let mut stats = run_pending_rescan(app);
    loop {
        if handled >= EVENT_DRAIN_COUNT_BUDGET
            || (handled > 0 && started_at.elapsed() >= EVENT_DRAIN_TIME_BUDGET)
        {
            break;
        }
        let event = match app.file_index_event_rx.try_recv() {
            Ok(event) => event,
            Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
        };
        stats.merge(apply_event(app, event));
        handled += 1;
    }
    if handled >= EVENT_DRAIN_COUNT_BUDGET || started_at.elapsed() >= EVENT_DRAIN_TIME_BUDGET {
        // Events may still be queued; come back without waiting for a tick.
        app.file_index_event_tx.wake.notify_one();
    }
    if stats.index_changed {
        refresh_after_mutation(app, &stats);
    }
    if stats.mention_changed || (stats.index_changed && app.mention.is_some()) {
        app.request_chat_repaint();
    }
    if handled > 0 {
        let duration_ms = elapsed_ms(started_at);
        tracing::debug!(
            target: crate::logging::targets::APP_FILE_INDEX,
            event_name = "file_index_events_drained",
            message = "file index events drained on app thread",
            duration_ms,
            handled,
            index_changed = stats.index_changed,
            mention_changed = stats.mention_changed,
            scan_entries = stats.scan_entries,
            fs_changes = stats.fs_changes,
            rebuilds = stats.rebuilds,
            scan_finished_event = stats.scan_finished,
            match_results = stats.match_results,
            count_budget_hit = handled >= EVENT_DRAIN_COUNT_BUDGET,
            time_budget_hit = started_at.elapsed() >= EVENT_DRAIN_TIME_BUDGET,
            total_entries = app.file_index.entries.len(),
            index_version = app.file_index.index_version,
            generation = app.file_index.generation,
            index_status = ?app.file_index.status,
            mention_active = app.mention.is_some(),
        );
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct MatcherUpsertStats {
    inserted: usize,
    replaced: usize,
}

#[derive(Default)]
struct MatcherEntries {
    entries: Vec<FileCandidate>,
    indices: HashMap<String, usize>,
}

impl MatcherEntries {
    fn len(&self) -> usize {
        self.entries.len()
    }

    fn iter(&self) -> impl Iterator<Item = &FileCandidate> {
        self.entries.iter()
    }

    fn reset(&mut self, entries: Vec<FileCandidate>) -> MatcherUpsertStats {
        self.entries.clear();
        self.indices.clear();
        self.entries.reserve(entries.len());
        self.indices.reserve(entries.len());

        let mut stats = MatcherUpsertStats::default();
        for entry in entries {
            let upsert_stats = self.upsert(entry);
            stats.inserted += upsert_stats.inserted;
            stats.replaced += upsert_stats.replaced;
        }
        stats
    }

    fn upsert(&mut self, candidate: FileCandidate) -> MatcherUpsertStats {
        if let Some(index) = self.indices.get(&candidate.rel_path).copied() {
            self.entries[index] = candidate;
            MatcherUpsertStats { replaced: 1, ..MatcherUpsertStats::default() }
        } else {
            let index = self.entries.len();
            self.indices.insert(candidate.rel_path.clone(), index);
            self.entries.push(candidate);
            MatcherUpsertStats { inserted: 1, ..MatcherUpsertStats::default() }
        }
    }

    fn remove_exact(&mut self, rel_path: &str) -> bool {
        let Some(index) = self.indices.remove(rel_path) else {
            return false;
        };

        self.entries.swap_remove(index);
        if index < self.entries.len() {
            self.indices.insert(self.entries[index].rel_path.clone(), index);
        }
        true
    }

    fn remove_prefix(&mut self, rel_prefix: &str) -> usize {
        let before = self.entries.len();
        self.entries.retain(|candidate| !candidate.rel_path.starts_with(rel_prefix));
        if self.entries.len() != before {
            self.rebuild_indices();
        }
        before - self.entries.len()
    }

    fn apply_change(&mut self, change: FileIndexChange) -> MatcherChangeStats {
        match change {
            FileIndexChange::Upsert(candidate) => {
                let stats = self.upsert(candidate);
                MatcherChangeStats {
                    inserted: stats.inserted,
                    replaced: stats.replaced,
                    ..MatcherChangeStats::default()
                }
            }
            FileIndexChange::RemoveExact { rel_path } => MatcherChangeStats {
                removed: usize::from(self.remove_exact(&rel_path)),
                ..MatcherChangeStats::default()
            },
            FileIndexChange::RemovePrefix { rel_prefix } => MatcherChangeStats {
                removed: self.remove_prefix(&rel_prefix),
                ..MatcherChangeStats::default()
            },
        }
    }

    fn rebuild_indices(&mut self) {
        self.indices.clear();
        self.indices.reserve(self.entries.len());
        for (index, entry) in self.entries.iter().enumerate() {
            self.indices.insert(entry.rel_path.clone(), index);
        }
    }
}

struct MentionMatcher {
    entries: MatcherEntries,
    engine: Nucleo<FileCandidate>,
    injector: Injector<FileCandidate>,
    last_query: String,
}

impl Default for MentionMatcher {
    fn default() -> Self {
        let mut config = NucleoConfig::DEFAULT.match_paths();
        config.prefer_prefix = true;
        let notify = Arc::new(|| {});
        let engine = Nucleo::new(config, notify, None, NUCLEO_COLUMNS);
        let injector = engine.injector();
        Self { entries: MatcherEntries::default(), engine, injector, last_query: String::new() }
    }
}

impl MentionMatcher {
    fn len(&self) -> usize {
        self.entries.len()
    }

    fn reset(&mut self, entries: Vec<FileCandidate>) -> MatcherUpsertStats {
        let stats = self.entries.reset(entries);
        self.rebuild_stream(true);
        stats
    }

    fn upsert_scan_batch(&mut self, batch: Vec<FileCandidate>) -> MatcherUpsertStats {
        let mut stats = MatcherUpsertStats::default();
        let mut needs_rebuild = false;
        for entry in batch {
            let upsert_stats = self.entries.upsert(entry.clone());
            stats.inserted += upsert_stats.inserted;
            stats.replaced += upsert_stats.replaced;
            if upsert_stats.inserted > 0 {
                self.inject(entry);
            }
            needs_rebuild |= upsert_stats.replaced > 0;
        }
        if needs_rebuild {
            self.rebuild_stream(false);
        }
        stats
    }

    fn apply_change_batch(&mut self, changes: Vec<FileIndexChange>) -> MatcherChangeStats {
        let mut stats = MatcherChangeStats::default();
        for change in changes {
            stats.merge(self.entries.apply_change(change));
        }
        if stats.inserted > 0 || stats.replaced > 0 || stats.removed > 0 {
            self.rebuild_stream(false);
        }
        stats
    }

    fn set_query(&mut self, query: &str) {
        let append = query.starts_with(&self.last_query);
        self.last_query.clear();
        self.last_query.push_str(query);
        self.engine.pattern.reparse(0, query, CaseMatching::Smart, Normalization::Smart, append);
    }

    fn tick(&mut self, timeout_ms: u64) -> nucleo::Status {
        self.engine.tick(timeout_ms)
    }

    fn candidates(&self, limit: usize) -> Vec<FileCandidate> {
        let snapshot = self.engine.snapshot();
        let window = limit.max(MENTION_RANK_WINDOW);
        let end = snapshot.matched_item_count().min(u32::try_from(window).unwrap_or(u32::MAX));
        let mut ranked = snapshot
            .matched_items(0..end)
            .enumerate()
            .map(|(nucleo_rank, item)| {
                let candidate = item.data.clone();
                let rank = mention_candidate_rank(&self.last_query, &candidate, nucleo_rank);
                (rank, candidate)
            })
            .collect::<Vec<_>>();
        ranked.sort_by(|(left_rank, left), (right_rank, right)| {
            left_rank.cmp(right_rank).then_with(|| left.rel_path_lower.cmp(&right.rel_path_lower))
        });
        ranked.into_iter().take(limit).map(|(_, candidate)| candidate).collect()
    }

    fn matched_item_count(&self) -> u32 {
        self.engine.snapshot().matched_item_count()
    }

    fn injected_items(&self) -> u32 {
        self.injector.injected_items()
    }

    fn rebuild_stream(&mut self, clear_snapshot: bool) {
        self.engine.restart(clear_snapshot);
        self.injector = self.engine.injector();
        let entries = self.entries.iter().cloned().collect::<Vec<_>>();
        for entry in entries {
            self.inject(entry);
        }
    }

    fn inject(&self, candidate: FileCandidate) {
        self.injector.push(candidate, |candidate, columns| {
            columns[0] = Utf32String::from(candidate.rel_path.as_str());
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct MentionCandidateRank {
    path_prefix_bucket: u8,
    depth: usize,
    relevance_bucket: u8,
    path_chars: usize,
    nucleo_rank: usize,
}

fn mention_candidate_rank(
    query: &str,
    candidate: &FileCandidate,
    nucleo_rank: usize,
) -> MentionCandidateRank {
    let query = query.trim().to_lowercase();
    let path = candidate.rel_path_lower.as_str();
    let basename = candidate.basename_lower.as_str();
    let path_prefix_bucket = u8::from(query.is_empty() || !path.starts_with(&query));
    let relevance_bucket = if !query.is_empty()
        && (basename.starts_with(&query)
            || path_segments(path).any(|segment| segment.starts_with(&query)))
    {
        0
    } else if query_terms_match_path(&query, path) {
        1
    } else {
        2
    };

    MentionCandidateRank {
        path_prefix_bucket,
        depth: candidate.depth,
        relevance_bucket,
        path_chars: candidate.rel_path.chars().count(),
        nucleo_rank,
    }
}

fn path_segments(path: &str) -> impl Iterator<Item = &str> {
    path.split('/').filter(|segment| !segment.is_empty())
}

fn query_terms_match_path(query: &str, path: &str) -> bool {
    let mut terms = query.split_whitespace().peekable();
    if terms.peek().is_none() {
        return false;
    }
    terms.all(|term| path.contains(term))
}

#[derive(Clone, Copy, Debug, Default)]
struct MatcherChangeStats {
    inserted: usize,
    replaced: usize,
    removed: usize,
}

impl MatcherChangeStats {
    fn merge(&mut self, other: Self) {
        self.inserted += other.inserted;
        self.replaced += other.replaced;
        self.removed += other.removed;
    }
}

fn apply_event(app: &mut App, event: FileIndexEvent) -> EventApplyStats {
    match event {
        FileIndexEvent::ScanBatch { generation, entries } => {
            apply_scan_batch(app, generation, entries)
        }
        FileIndexEvent::ScanFinished { generation, limited } => {
            apply_scan_finished(app, generation, limited)
        }
        FileIndexEvent::FsBatch { generation, changes } => apply_fs_batch(app, generation, changes),
        FileIndexEvent::RebuildRequested { generation } => {
            // Scanning a folder that exceeds the limit again only exceeds it again.
            if generation != app.file_index.generation || app.file_index.status.is_limited() {
                return EventApplyStats::default();
            }
            app.file_index.rebuild_pending = true;
            run_pending_rescan(app)
        }
        FileIndexEvent::MatchResult(result) => {
            let mention_changed = crate::app::input::mention::apply_match_result(app, result);
            EventApplyStats { mention_changed, match_results: 1, ..EventApplyStats::default() }
        }
    }
}

fn apply_scan_batch(
    app: &mut App,
    generation: u64,
    entries: Vec<FileCandidate>,
) -> EventApplyStats {
    if generation != app.file_index.generation || app.file_index.status.is_limited() {
        return EventApplyStats::default();
    }
    let scan_entries = entries.len();
    let mut matcher_entries = Vec::with_capacity(entries.len());
    let mut limited = false;
    for entry in entries {
        if app.file_index.scan_overrides.blocks(&entry.rel_path) {
            continue;
        }
        match app.file_index.admit(&entry) {
            Admission::Added => matcher_entries.push(entry),
            Admission::Known => {}
            Admission::Full => {
                limited = true;
                break;
            }
        }
    }
    let index_changed = limited || !matcher_entries.is_empty();
    if !matcher_entries.is_empty() {
        let index_version = bump_index_version(app);
        send_matcher_command(
            app,
            FileIndexMatcherCommand::ScanBatch {
                generation,
                index_version,
                entries: matcher_entries,
            },
        );
    }
    if limited {
        finish_index(app, FileIndexStatus::Limited);
    }
    EventApplyStats {
        index_changed,
        scan_entries,
        scan_finished: limited,
        ..EventApplyStats::default()
    }
}

fn apply_scan_finished(app: &mut App, generation: u64, limited: bool) -> EventApplyStats {
    if generation != app.file_index.generation || app.file_index.status.is_limited() {
        return EventApplyStats::default();
    }
    finish_index(app, if limited { FileIndexStatus::Limited } else { FileIndexStatus::Complete });
    EventApplyStats { index_changed: true, scan_finished: true, ..EventApplyStats::default() }
}

/// Ends the scan and drops the entries a rescan did not find again. A limited
/// index is final: it stops watching and forgets any rescan it still owed.
fn finish_index(app: &mut App, status: FileIndexStatus) {
    let index = &mut app.file_index;
    index.status = status;
    index.scan = None;
    index.scan_overrides = ScanOverrides::default();
    if status.is_limited() {
        index.watch = None;
        index.rebuild_pending = false;
    }
    let mut changes = Vec::with_capacity(index.unconfirmed.len());
    for rel_path in std::mem::take(&mut index.unconfirmed) {
        index.entries.remove(&rel_path);
        changes.push(FileIndexChange::RemoveExact { rel_path });
    }
    let generation = index.generation;
    let index_version = bump_index_version(app);
    if !changes.is_empty() {
        send_matcher_command(
            app,
            FileIndexMatcherCommand::FsBatch { generation, index_version, changes },
        );
    }
    send_matcher_command(
        app,
        FileIndexMatcherCommand::ScanFinished { generation, index_version, status },
    );
}

fn apply_fs_batch(
    app: &mut App,
    generation: u64,
    changes: Vec<FileIndexChange>,
) -> EventApplyStats {
    if generation != app.file_index.generation || app.file_index.status.is_limited() {
        return EventApplyStats::default();
    }
    let fs_changes = changes.len();
    let mut matcher_changes = Vec::with_capacity(changes.len());
    let mut limited = false;
    for change in changes {
        if !app.file_index.status.is_finished() {
            app.file_index.scan_overrides.record_change(&change);
        }
        if app.file_index.apply_change(&change) {
            matcher_changes.push(change);
        } else {
            limited = true;
            break;
        }
    }
    if matcher_changes.is_empty() && !limited {
        return EventApplyStats { fs_changes, ..EventApplyStats::default() };
    }
    if !matcher_changes.is_empty() {
        let index_version = bump_index_version(app);
        send_matcher_command(
            app,
            FileIndexMatcherCommand::FsBatch {
                generation,
                index_version,
                changes: matcher_changes,
            },
        );
    }
    if limited {
        finish_index(app, FileIndexStatus::Limited);
    }
    EventApplyStats {
        index_changed: true,
        fs_changes,
        scan_finished: limited,
        ..EventApplyStats::default()
    }
}

fn refresh_after_mutation(app: &mut App, stats: &EventApplyStats) {
    if app.mention.is_some() {
        if stats.scan_finished || stats.fs_changes > 0 || stats.rebuilds > 0 {
            crate::app::input::mention::refresh_from_file_index(app);
        } else {
            crate::app::input::mention::refresh_from_file_index_after_scan_batch(app);
        }
    }
}

fn bump_index_version(app: &mut App) -> u64 {
    app.file_index.index_version = app.file_index.index_version.saturating_add(1);
    app.file_index.index_version
}

fn ensure_matcher(app: &mut App) {
    if app.file_index.matcher.is_some() {
        return;
    }
    let generation = app.file_index.generation;
    let index_version = app.file_index.index_version;
    let entries = app.file_index.entries.values().cloned().collect();
    let status = app.file_index.status;
    app.file_index.matcher = Some(spawn_matcher(generation, app.file_index_event_tx.clone()));
    send_matcher_command(
        app,
        FileIndexMatcherCommand::Reset { generation, index_version, entries, status },
    );
}

fn send_matcher_command(app: &mut App, command: FileIndexMatcherCommand) {
    let Some(matcher) = app.file_index.matcher.as_ref() else {
        return;
    };
    let error_kind = match matcher.index_tx.try_send(command) {
        Ok(()) => {
            matcher.waker.wake();
            return;
        }
        Err(TrySendError::Full(_)) => "full",
        Err(TrySendError::Disconnected(_)) => "disconnected",
    };
    app.file_index.matcher = None;
    tracing::warn!(
        target: crate::logging::targets::APP_FILE_INDEX,
        event_name = "file_index_matcher_send_failed",
        message = "file index matcher command channel is unavailable; matcher will rebuild on demand",
        error_kind,
        generation = app.file_index.generation,
        index_version = app.file_index.index_version,
    );
}

fn spawn_matcher(generation: u64, event_tx: FileIndexEventSender) -> FileIndexMatcherHandle {
    let (index_tx, index_rx) = mpsc::sync_channel(MATCHER_INDEX_QUEUE_CAPACITY);
    let (query_tx, query_rx) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        FileIndexMatcherRuntime::new(generation, index_rx, query_rx, event_tx).run();
    });
    let waker = MatcherWaker(Some(thread.thread().clone()));
    FileIndexMatcherHandle { index_tx, query_tx, waker }
}

struct FileIndexMatcherRuntime {
    generation: u64,
    index_version: u64,
    matcher: MentionMatcher,
    status: FileIndexStatus,
    index_rx: Receiver<FileIndexMatcherCommand>,
    query_rx: Receiver<MentionMatchRequest>,
    event_tx: FileIndexEventSender,
}

struct CoalescedQuery {
    request: MentionMatchRequest,
    replaced_queries: usize,
}

impl FileIndexMatcherRuntime {
    fn new(
        generation: u64,
        index_rx: Receiver<FileIndexMatcherCommand>,
        query_rx: Receiver<MentionMatchRequest>,
        event_tx: FileIndexEventSender,
    ) -> Self {
        Self {
            generation,
            index_version: 0,
            matcher: MentionMatcher::default(),
            status: FileIndexStatus::Scanning,
            index_rx,
            query_rx,
            event_tx,
        }
    }

    fn run(mut self) {
        tracing::debug!(
            target: crate::logging::targets::APP_FILE_INDEX,
            event_name = "file_index_matcher_started",
            message = "file index matcher thread started",
            generation = self.generation,
        );

        loop {
            if !self.handle_next_command() {
                break;
            }
        }

        tracing::debug!(
            target: crate::logging::targets::APP_FILE_INDEX,
            event_name = "file_index_matcher_stopped",
            message = "file index matcher thread stopped",
            generation = self.generation,
            index_version = self.index_version,
        );
    }

    fn handle_next_command(&mut self) -> bool {
        if let Ok(request) = self.query_rx.try_recv() {
            return self.handle_query(request);
        }

        match self.index_rx.try_recv() {
            Ok(command) => {
                self.apply_index_command(command);
                true
            }
            // Every send and the handle's drop unpark this thread; a spurious
            // wake only repeats the checks above.
            Err(TryRecvError::Empty) => {
                std::thread::park();
                true
            }
            Err(TryRecvError::Disconnected) => {
                self.query_rx.try_recv().is_ok_and(|request| self.handle_query(request))
            }
        }
    }

    fn handle_query(&mut self, request: MentionMatchRequest) -> bool {
        let coalesced = self.coalesce_query(request);
        self.catch_up_with(coalesced.request.generation);
        if coalesced.request.generation != self.generation {
            tracing::debug!(
                target: crate::logging::targets::APP_FILE_INDEX,
                event_name = "file_index_matcher_query_rejected",
                message = "file index matcher rejected stale mention query",
                matcher_generation = self.generation,
                request_generation = coalesced.request.generation,
                sequence = coalesced.request.sequence,
                query_chars = coalesced.request.query.chars().count(),
                replaced_queries = coalesced.replaced_queries,
            );
            return true;
        }
        self.complete_query(coalesced)
    }

    /// Queries overtake index commands. The command that starts a generation is
    /// sent before that generation's first query, so it is already queued here.
    fn catch_up_with(&mut self, generation: u64) {
        while self.generation < generation {
            let Ok(command) = self.index_rx.try_recv() else { return };
            self.apply_index_command(command);
        }
    }

    fn coalesce_query(&mut self, mut latest: MentionMatchRequest) -> CoalescedQuery {
        let mut replaced_queries = 0;
        loop {
            match self.query_rx.try_recv() {
                Ok(request) => {
                    latest = request;
                    replaced_queries += 1;
                }
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => {
                    return CoalescedQuery { request: latest, replaced_queries };
                }
            }
        }
    }

    fn apply_index_command(&mut self, command: FileIndexMatcherCommand) {
        match command {
            FileIndexMatcherCommand::Reset { generation, index_version, entries, status } => {
                self.reset(generation, index_version, entries, status);
            }
            FileIndexMatcherCommand::Rescan { generation, index_version } => {
                self.generation = generation;
                self.index_version = index_version;
                self.status = FileIndexStatus::Scanning;
            }
            FileIndexMatcherCommand::ScanBatch { generation, index_version, entries: batch } => {
                self.apply_scan_batch(generation, index_version, batch);
            }
            FileIndexMatcherCommand::ScanFinished { generation, index_version, status } => {
                self.apply_scan_finished(generation, index_version, status);
            }
            FileIndexMatcherCommand::FsBatch { generation, index_version, changes } => {
                self.apply_fs_batch(generation, index_version, changes);
            }
        }
    }

    fn apply_scan_batch(&mut self, generation: u64, index_version: u64, batch: Vec<FileCandidate>) {
        if generation != self.generation {
            self.log_ignored_index_command(
                "file index matcher ignored stale scan batch",
                generation,
                index_version,
                Some(batch.len()),
                None,
            );
            return;
        }

        let entries_before = self.matcher.len();
        let batch_len = batch.len();
        let upserts = self.matcher.upsert_scan_batch(batch);
        self.index_version = index_version;
        tracing::debug!(
            target: crate::logging::targets::APP_FILE_INDEX,
            event_name = "file_index_matcher_scan_batch_applied",
            message = "file index matcher applied scan batch",
            generation = self.generation,
            index_version = self.index_version,
            batch_entries = batch_len,
            inserted = upserts.inserted,
            replaced = upserts.replaced,
            entries_before,
            entries_after = self.matcher.len(),
            injected_items = self.matcher.injected_items(),
        );
    }

    fn apply_scan_finished(
        &mut self,
        generation: u64,
        index_version: u64,
        status: FileIndexStatus,
    ) {
        if generation != self.generation {
            self.log_ignored_index_command(
                "file index matcher ignored stale scan finished",
                generation,
                index_version,
                None,
                None,
            );
            return;
        }

        self.status = status;
        self.index_version = index_version;
        tracing::debug!(
            target: crate::logging::targets::APP_FILE_INDEX,
            event_name = "file_index_matcher_scan_finished_applied",
            message = "file index matcher applied scan finished",
            generation = self.generation,
            index_version = self.index_version,
            entries = self.matcher.len(),
            injected_items = self.matcher.injected_items(),
            index_status = ?self.status,
        );
    }

    fn apply_fs_batch(
        &mut self,
        generation: u64,
        index_version: u64,
        changes: Vec<FileIndexChange>,
    ) {
        if generation != self.generation {
            self.log_ignored_index_command(
                "file index matcher ignored stale filesystem batch",
                generation,
                index_version,
                None,
                Some(changes.len()),
            );
            return;
        }

        let entries_before = self.matcher.len();
        let changes_len = changes.len();
        let change_stats = self.matcher.apply_change_batch(changes);
        self.index_version = index_version;
        tracing::debug!(
            target: crate::logging::targets::APP_FILE_INDEX,
            event_name = "file_index_matcher_fs_batch_applied",
            message = "file index matcher applied filesystem batch",
            generation = self.generation,
            index_version = self.index_version,
            changes = changes_len,
            inserted = change_stats.inserted,
            replaced = change_stats.replaced,
            removed = change_stats.removed,
            entries_before,
            entries_after = self.matcher.len(),
            injected_items = self.matcher.injected_items(),
        );
    }

    fn log_ignored_index_command(
        &self,
        message: &'static str,
        generation: u64,
        index_version: u64,
        batch_entries: Option<usize>,
        changes: Option<usize>,
    ) {
        tracing::debug!(
            target: crate::logging::targets::APP_FILE_INDEX,
            event_name = "file_index_matcher_index_command_ignored",
            message,
            matcher_generation = self.generation,
            command_generation = generation,
            index_version,
            batch_entries,
            changes,
        );
    }

    fn reset(
        &mut self,
        generation: u64,
        index_version: u64,
        entries: Vec<FileCandidate>,
        status: FileIndexStatus,
    ) {
        let entries_before = self.matcher.len();
        let incoming_entries = entries.len();
        self.generation = generation;
        self.index_version = index_version;
        let upserts = self.matcher.reset(entries);
        self.status = status;
        tracing::debug!(
            target: crate::logging::targets::APP_FILE_INDEX,
            event_name = "file_index_matcher_reset",
            message = "file index matcher state reset",
            generation = self.generation,
            index_version = self.index_version,
            entries_before,
            incoming_entries,
            entries = self.matcher.len(),
            injected_items = self.matcher.injected_items(),
            inserted = upserts.inserted,
            replaced = upserts.replaced,
            index_status = ?self.status,
        );
    }

    fn complete_query(&mut self, mut coalesced: CoalescedQuery) -> bool {
        let started_at = Instant::now();
        self.matcher.set_query(&coalesced.request.query);
        let mut tick_count = 0usize;
        let mut interrupted_queries = 0usize;
        let mut status = self.matcher.tick(0);
        while status.running {
            status = self.matcher.tick(NUCLEO_QUERY_TICK_MS);
            tick_count += 1;
            match self.query_rx.try_recv() {
                Ok(request) => {
                    coalesced.request = request;
                    coalesced.replaced_queries += 1;
                    interrupted_queries += 1;
                    self.matcher.set_query(&coalesced.request.query);
                    status = self.matcher.tick(0);
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => break,
            }
        }
        let request = coalesced.request;
        if request.generation != self.generation {
            return self.handle_query(request);
        }
        let candidates = self.matcher.candidates(MAX_CANDIDATES);
        let duration_ms = elapsed_ms(started_at);
        tracing::debug!(
            target: crate::logging::targets::APP_FILE_INDEX,
            event_name = "file_index_matcher_query_finished",
            message = "file index matcher completed mention query",
            duration_ms,
            generation = self.generation,
            index_version = self.index_version,
            requested_index_version = request.index_version,
            sequence = request.sequence,
            entries = self.matcher.len(),
            injected_items = self.matcher.injected_items(),
            matched_items = self.matcher.matched_item_count(),
            query_chars = request.query.chars().count(),
            query_bytes = request.query.len(),
            result_count = candidates.len(),
            index_status = ?self.status,
            match_strategy = "nucleo",
            nucleo_ticks = tick_count,
            nucleo_running = status.running,
            interrupted_queries,
            replaced_queries = coalesced.replaced_queries,
        );
        let result = MentionMatchResult {
            generation: self.generation,
            index_version: self.index_version,
            sequence: request.sequence,
            query: request.query,
            candidates,
            status: self.status,
        };
        self.event_tx.send(FileIndexEvent::MatchResult(result)).is_ok()
    }
}

fn spawn_scan(
    root: PathBuf,
    generation: u64,
    respect_gitignore: bool,
    event_tx: FileIndexEventSender,
) -> FileIndexScanHandle {
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_clone = Arc::clone(&cancel);
    std::thread::spawn(move || {
        run_scan(&root, generation, respect_gitignore, &cancel_clone, &event_tx);
    });
    FileIndexScanHandle { cancel }
}

fn run_scan(
    root: &Path,
    generation: u64,
    respect_gitignore: bool,
    cancel: &Arc<AtomicBool>,
    event_tx: &FileIndexEventSender,
) {
    run_scan_with_limit(root, generation, respect_gitignore, cancel, event_tx, MAX_INDEX_ENTRIES);
}

fn run_scan_with_limit(
    root: &Path,
    generation: u64,
    respect_gitignore: bool,
    cancel: &Arc<AtomicBool>,
    event_tx: &FileIndexEventSender,
    max_entries: usize,
) {
    run_scan_from(root, generation, respect_gitignore, cancel, event_tx, max_entries, |emit| {
        for_each_candidate(&mut IgnoreRules::new(root, respect_gitignore), root, Some(cancel), emit)
    });
}

fn run_scan_from(
    root: &Path,
    generation: u64,
    respect_gitignore: bool,
    cancel: &Arc<AtomicBool>,
    event_tx: &FileIndexEventSender,
    max_entries: usize,
    produce: impl FnOnce(&mut dyn FnMut(FileCandidate) -> bool) -> bool,
) {
    let started_at = Instant::now();
    log_scan_started(root, generation, respect_gitignore, max_entries);
    let mut batch = Vec::with_capacity(SCAN_BATCH_SIZE);
    let mut candidates_seen = 0usize;
    let mut batches_sent = 0usize;
    let mut limited = false;
    let mut receiver_dropped = false;
    let mut emit_candidate = |candidate: FileCandidate| {
        if candidates_seen >= max_entries {
            limited = true;
            return false;
        }
        candidates_seen += 1;
        batch.push(candidate);
        if batch.len() < SCAN_BATCH_SIZE {
            return true;
        }
        batches_sent += 1;
        if batches_sent == 1 || batches_sent % 64 == 0 {
            tracing::debug!(
                target: crate::logging::targets::APP_FILE_INDEX,
                event_name = "file_index_scan_progress",
                message = "file index scan emitted candidate batch",
                generation,
                candidates_seen,
                batches_sent,
                duration_ms = elapsed_ms(started_at),
            );
        }
        let sent = event_tx
            .send(FileIndexEvent::ScanBatch { generation, entries: std::mem::take(&mut batch) })
            .is_ok();
        receiver_dropped = !sent;
        sent
    };
    let scan_complete = produce(&mut emit_candidate);
    if !scan_complete && !limited {
        tracing::info!(
            target: crate::logging::targets::APP_FILE_INDEX,
            event_name = "file_index_scan_cancelled",
            message = "file index scan cancelled before completion",
            generation,
            candidates_seen,
            batches_sent,
            duration_ms = elapsed_ms(started_at),
        );
        return;
    }
    if receiver_dropped || cancel.load(AtomicOrdering::Relaxed) {
        return;
    }
    let final_batch_len = batch.len();
    if !batch.is_empty() {
        batches_sent += 1;
        if event_tx.send(FileIndexEvent::ScanBatch { generation, entries: batch }).is_err() {
            tracing::info!(
                target: crate::logging::targets::APP_FILE_INDEX,
                event_name = "file_index_scan_abandoned",
                message = "file index scan receiver dropped before final batch",
                generation,
                candidates_seen,
                batches_sent,
                final_batch_len,
                duration_ms = elapsed_ms(started_at),
            );
            return;
        }
    }
    let _ = event_tx.send(FileIndexEvent::ScanFinished { generation, limited });
    tracing::info!(
        target: crate::logging::targets::APP_FILE_INDEX,
        event_name = "file_index_scan_finished",
        message = "file index scan finished",
        generation,
        candidates_seen,
        batches_sent,
        final_batch_len,
        limited,
        max_entries,
        duration_ms = elapsed_ms(started_at),
    );
}

fn log_scan_started(root: &Path, generation: u64, respect_gitignore: bool, max_entries: usize) {
    tracing::info!(
        target: crate::logging::targets::APP_FILE_INDEX,
        event_name = "file_index_scan_started",
        message = "file index scan started",
        generation,
        root = %root.display(),
        respect_gitignore,
        batch_size = SCAN_BATCH_SIZE,
        max_entries,
    );
}

fn spawn_watch(
    root: &Path,
    generation: u64,
    respect_gitignore: bool,
    event_tx: FileIndexEventSender,
) -> FileIndexWatchHandle {
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_clone = Arc::clone(&cancel);
    let shared_generation = Arc::new(AtomicU64::new(generation));
    let generation_for_thread = Arc::clone(&shared_generation);
    let root_for_thread = root.to_path_buf();
    std::thread::spawn(move || {
        run_watch(
            &root_for_thread,
            &generation_for_thread,
            respect_gitignore,
            &cancel_clone,
            &event_tx,
        );
    });
    FileIndexWatchHandle { cancel, generation: shared_generation }
}

fn run_watch(
    root: &Path,
    generation: &AtomicU64,
    respect_gitignore: bool,
    cancel: &AtomicBool,
    event_tx: &FileIndexEventSender,
) {
    let generation_value = generation.load(AtomicOrdering::Relaxed);
    tracing::info!(
        target: crate::logging::targets::APP_FILE_INDEX,
        event_name = "file_index_watch_started",
        message = "file index watcher thread started",
        generation = generation_value,
        root = %root.display(),
        respect_gitignore,
        debounce_ms = WATCH_DEBOUNCE_INTERVAL.as_millis(),
    );
    let watch_overflowed = Arc::new(AtomicBool::new(false));
    let watch_overflowed_for_callback = Arc::clone(&watch_overflowed);
    let (watch_tx, watch_rx) = mpsc::sync_channel(WATCH_EVENT_QUEUE_CAPACITY);
    let mut filter = WatchPathFilter::new(root, respect_gitignore);
    let mut watcher =
        match notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
            let result = match result {
                Ok(event) => match filter.admit(event) {
                    Some(event) => Ok(event),
                    None => return,
                },
                Err(err) => Err(err),
            };
            if matches!(watch_tx.try_send(result), Err(TrySendError::Full(_))) {
                watch_overflowed_for_callback.store(true, AtomicOrdering::Relaxed);
            }
        }) {
            Ok(watcher) => watcher,
            Err(err) => {
                tracing::warn!(
                    target: crate::logging::targets::APP_FILE_INDEX,
                    event_name = "file_index_watch_setup_failed",
                    message = "file index watcher setup failed",
                    generation = generation_value,
                    root = %root.display(),
                    error_message = %err,
                );
                return;
            }
        };
    if let Err(err) = notify::Watcher::watch(&mut watcher, root, notify::RecursiveMode::Recursive) {
        tracing::warn!(
            target: crate::logging::targets::APP_FILE_INDEX,
            event_name = "file_index_watch_start_failed",
            message = "file index watcher start failed",
            generation = generation_value,
            root = %root.display(),
            error_message = %err,
        );
        return;
    }
    run_watch_loop(
        root,
        generation,
        respect_gitignore,
        cancel,
        &watch_overflowed,
        &watch_rx,
        event_tx,
    );
}

fn run_watch_loop(
    root: &Path,
    generation: &AtomicU64,
    respect_gitignore: bool,
    cancel: &AtomicBool,
    watch_overflowed: &AtomicBool,
    watch_rx: &Receiver<notify::Result<notify::Event>>,
    event_tx: &FileIndexEventSender,
) {
    let mut pending = Vec::new();
    while !cancel.load(AtomicOrdering::Relaxed) {
        if watch_overflowed.swap(false, AtomicOrdering::Relaxed) {
            tracing::warn!(
                target: crate::logging::targets::APP_FILE_INDEX,
                event_name = "file_index_watch_overflowed",
                message = "file index watcher exceeded its event buffer; requesting a rescan",
                generation = generation.load(AtomicOrdering::Relaxed),
                root = %root.display(),
                queue_capacity = WATCH_EVENT_QUEUE_CAPACITY,
            );
            // The rescan reads the filesystem after this point, so queued
            // notifications are superseded by it.
            pending.clear();
            if !request_rebuild(generation, event_tx) {
                return;
            }
            continue;
        }
        let timeout =
            if pending.is_empty() { WATCH_POLL_INTERVAL } else { WATCH_DEBOUNCE_INTERVAL };
        match watch_rx.recv_timeout(timeout) {
            Ok(event) => {
                pending.push(event);
                if pending.len() >= WATCH_EVENT_QUEUE_CAPACITY {
                    tracing::warn!(
                        target: crate::logging::targets::APP_FILE_INDEX,
                        event_name = "file_index_watch_batch_limit_reached",
                        message = "file index watcher exceeded its debounce batch; requesting a rescan",
                        generation = generation.load(AtomicOrdering::Relaxed),
                        root = %root.display(),
                        batch_limit = WATCH_EVENT_QUEUE_CAPACITY,
                    );
                    pending.clear();
                    if !request_rebuild(generation, event_tx) {
                        return;
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) if pending.is_empty() => {}
            Err(RecvTimeoutError::Timeout) => {
                if !send_watch_events(
                    root,
                    generation.load(AtomicOrdering::Relaxed),
                    respect_gitignore,
                    pending.drain(..),
                    event_tx,
                ) {
                    return;
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    let _ = send_watch_events(
        root,
        generation.load(AtomicOrdering::Relaxed),
        respect_gitignore,
        pending,
        event_tx,
    );
}

fn request_rebuild(generation: &AtomicU64, event_tx: &FileIndexEventSender) -> bool {
    let generation = generation.load(AtomicOrdering::Relaxed);
    event_tx.send(FileIndexEvent::RebuildRequested { generation }).is_ok()
}

fn send_watch_events(
    root: &Path,
    generation: u64,
    respect_gitignore: bool,
    events: impl IntoIterator<Item = notify::Result<notify::Event>>,
    event_tx: &FileIndexEventSender,
) -> bool {
    normalize_watch_events(root, generation, respect_gitignore, events)
        .into_iter()
        .all(|event| event_tx.send(event).is_ok())
}

fn normalize_watch_events(
    root: &Path,
    generation: u64,
    respect_gitignore: bool,
    events: impl IntoIterator<Item = notify::Result<notify::Event>>,
) -> Vec<FileIndexEvent> {
    use notify::event::{CreateKind, EventKind, ModifyKind, RemoveKind, RenameMode};

    let mut rebuild = false;
    let mut changed_paths = Vec::new();
    // Paths whose existence or identity changed. A directory reported only as
    // modified keeps its contents, and its children report their own changes.
    let mut structural_paths = Vec::new();
    let mut raw_events = 0usize;

    for event in events {
        raw_events += 1;
        let event = match event {
            Ok(event) => event,
            Err(err) => {
                tracing::warn!(
                    target: crate::logging::targets::APP_FILE_INDEX,
                    event_name = "file_index_watch_event_failed",
                    message = "file index watcher event failed",
                    generation,
                    error_message = %err,
                );
                rebuild = true;
                continue;
            }
        };

        if matches_ignore_semantics_change(root, &event.paths) {
            rebuild = true;
            continue;
        }

        if matches!(
            event.kind,
            EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))
        ) {
            extend_unique_paths(&mut structural_paths, event.paths.iter().cloned());
        }

        match event.kind {
            EventKind::Create(CreateKind::Any | CreateKind::File | CreateKind::Folder)
            | EventKind::Modify(
                ModifyKind::Any
                | ModifyKind::Data(_)
                | ModifyKind::Metadata(_)
                | ModifyKind::Name(
                    RenameMode::Any | RenameMode::Both | RenameMode::From | RenameMode::To,
                ),
            )
            | EventKind::Remove(RemoveKind::Any | RemoveKind::File | RemoveKind::Folder) => {
                extend_unique_paths(&mut changed_paths, event.paths);
            }
            EventKind::Other => {
                rebuild = true;
            }
            _ => {}
        }
    }

    if rebuild {
        tracing::debug!(
            target: crate::logging::targets::APP_FILE_INDEX,
            event_name = "file_index_watch_batch_rebuild",
            message = "file index watcher batch requested rebuild",
            generation,
            raw_events,
            changed_paths = changed_paths.len(),
        );
        return vec![FileIndexEvent::RebuildRequested { generation }];
    }

    // Notifications may be coalesced or reordered. Reconcile each affected path
    // with the filesystem after the debounce batch instead of replaying kinds.
    let changes = collect_path_changes(root, respect_gitignore, &changed_paths, &structural_paths);
    let events = chunk_fs_changes(generation, changes);
    if raw_events > 0 {
        tracing::debug!(
            target: crate::logging::targets::APP_FILE_INDEX,
            event_name = "file_index_watch_batch_normalized",
            message = "file index watcher batch normalized",
            generation,
            raw_events,
            changed_paths = changed_paths.len(),
            fs_batches = events.len(),
        );
    }

    events
}

fn chunk_fs_changes(generation: u64, changes: Vec<FileIndexChange>) -> Vec<FileIndexEvent> {
    let mut changes = changes.into_iter();
    let mut events = Vec::new();
    loop {
        let batch = changes.by_ref().take(SCAN_BATCH_SIZE).collect::<Vec<_>>();
        if batch.is_empty() {
            return events;
        }
        events.push(FileIndexEvent::FsBatch { generation, changes: batch });
    }
}

fn extend_unique_paths(paths: &mut Vec<PathBuf>, next_paths: impl IntoIterator<Item = PathBuf>) {
    for path in next_paths {
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
}

fn matches_ignore_semantics_change(root: &Path, paths: &[PathBuf]) -> bool {
    paths.iter().any(|path| {
        let Some(rel) = normalize_relative_path(root, path) else {
            return false;
        };
        rel == ".gitignore"
            || rel == ".ignore"
            || rel.ends_with("/.gitignore")
            || rel.ends_with("/.ignore")
    }) || paths.iter().any(|path| {
        path.file_name().is_some_and(|name| name == "exclude")
            && path.parent().and_then(Path::file_name).is_some_and(|name| name == "info")
            && path
                .parent()
                .and_then(Path::parent)
                .and_then(Path::file_name)
                .is_some_and(|name| name == ".git")
    })
}

fn collect_path_changes(
    root: &Path,
    respect_gitignore: bool,
    paths: &[PathBuf],
    structural_paths: &[PathBuf],
) -> Vec<FileIndexChange> {
    let mut changes = Vec::new();
    // Built per batch, so it always reads the current ignore files.
    let mut visibility = PathVisibility::new(root, respect_gitignore);
    // A created or renamed directory brings its whole subtree.
    let subtrees: HashSet<&Path> =
        structural_paths.iter().map(PathBuf::as_path).filter(|path| path.is_dir()).collect();
    for path in paths {
        let Some(rel_path) = normalize_relative_path(root, path) else {
            continue;
        };
        if path.ancestors().skip(1).any(|dir| subtrees.contains(dir)) {
            continue;
        }
        if path.is_dir() {
            if subtrees.contains(path.as_path()) {
                // The subtree replaces any file that held the same path.
                changes.push(FileIndexChange::RemoveExact { rel_path: rel_path.clone() });
                changes.push(FileIndexChange::RemovePrefix {
                    rel_prefix: ensure_dir_suffix(rel_path),
                });
                if visibility.is_visible(path, true) {
                    for_each_candidate(&mut visibility.rules, path, None, &mut |candidate| {
                        changes.push(FileIndexChange::Upsert(candidate));
                        true
                    });
                }
            }
            continue;
        }
        // A current file or missing path cannot retain children from a directory
        // that occupied the same path before this notification batch.
        changes.push(FileIndexChange::RemovePrefix {
            rel_prefix: ensure_dir_suffix(rel_path.clone()),
        });
        if path.is_file()
            && visibility.is_visible(path, false)
            && let Some(candidate) = candidate_from_path(root, path, false)
        {
            changes.push(FileIndexChange::Upsert(candidate));
        } else {
            changes.push(FileIndexChange::RemoveExact { rel_path });
        }
    }
    changes
}

/// Decides whether a full scan would index a path, without walking to it.
struct PathVisibility {
    root: PathBuf,
    /// `None` when the file system cannot resolve paths, which leaves nothing
    /// to compare a path with.
    resolved_root: Option<PathBuf>,
    rules: IgnoreRules,
}

impl PathVisibility {
    fn new(root: &Path, respect_gitignore: bool) -> Self {
        Self {
            root: root.to_path_buf(),
            resolved_root: root.canonicalize().ok(),
            rules: IgnoreRules::new(root, respect_gitignore),
        }
    }

    fn is_visible(&mut self, path: &Path, is_dir: bool) -> bool {
        !self.rules.is_ignored(path, is_dir) && self.is_scan_spelling(path)
    }

    /// The scan does not follow links and lists every path under its real name.
    /// A notification may name a path through a link or by a Windows short name.
    fn is_scan_spelling(&self, path: &Path) -> bool {
        let Some(resolved_root) = &self.resolved_root else {
            return true;
        };
        let Ok(rel) = path.strip_prefix(&self.root) else {
            return false;
        };
        path.canonicalize().is_ok_and(|resolved| resolved == resolved_root.join(rel))
    }
}

/// Drops watcher notifications for paths the scan never indexes, such as build
/// output and Git internals, so they cannot flood the watcher. A deleted
/// directory no longer matches directory-only rules and is kept: it only
/// reconciles to a no-op removal.
struct WatchPathFilter {
    root: PathBuf,
    respect_gitignore: bool,
    rules: IgnoreRules,
}

impl WatchPathFilter {
    fn new(root: &Path, respect_gitignore: bool) -> Self {
        Self {
            root: root.to_path_buf(),
            respect_gitignore,
            rules: IgnoreRules::new(root, respect_gitignore),
        }
    }

    fn admit(&mut self, mut event: notify::Event) -> Option<notify::Event> {
        if self.changes_rules(&event.paths) {
            self.rules = IgnoreRules::new(&self.root, self.respect_gitignore);
            return Some(event);
        }
        if event.paths.is_empty() {
            return Some(event);
        }
        event.paths.retain(|path| !self.rules.is_ignored(path, path.is_dir()));
        (!event.paths.is_empty()).then_some(event)
    }

    fn changes_rules(&mut self, paths: &[PathBuf]) -> bool {
        paths.iter().any(|path| {
            // The directory the rules apply to: the repository for its exclude
            // file, otherwise the one that holds the ignore file.
            let scope = path
                .ancestors()
                .find(|dir| dir.file_name().is_some_and(|name| name == ".git"))
                .unwrap_or(path)
                .parent();
            matches_ignore_semantics_change(&self.root, std::slice::from_ref(path))
                && !scope.is_some_and(|dir| self.rules.is_ignored(dir, true))
        })
    }
}

/// The one definition of which paths the index leaves out. Ignore files are
/// read once per directory; build new rules to see later edits.
struct IgnoreRules {
    root: PathBuf,
    matcher: Option<IncrementalIgnore>,
}

impl IgnoreRules {
    fn new(root: &Path, respect_gitignore: bool) -> Self {
        let mut builder = WalkBuilder::new(root);
        builder
            .hidden(false)
            .git_ignore(respect_gitignore)
            .git_global(respect_gitignore)
            .git_exclude(respect_gitignore);
        Self { root: root.to_path_buf(), matcher: builder.build_matchers().pop() }
    }

    /// Whether the scan skips `path` or one of its parent directories. Paths
    /// outside the root have no rules here.
    fn is_ignored(&mut self, path: &Path, is_dir: bool) -> bool {
        let Ok(rel) = path.strip_prefix(&self.root) else {
            return false;
        };
        rel.iter().any(is_git_internals)
            || self.matcher.as_mut().is_some_and(|matcher| matcher.matched(rel, is_dir).is_ignore())
    }
}

/// Git internals change on every Git command and are never useful mention
/// targets, so both the scan and the watcher drop them.
fn is_git_internals(name: &std::ffi::OsStr) -> bool {
    name == ".git"
}

/// Emits everything the index holds at and below `walk_root`, which must be the
/// root of `rules` or a visible directory below it. Goes level by level, so an
/// index that reaches its limit lacks the most deeply nested paths, not the
/// folders that happen to sort last. Links are neither listed nor followed.
fn for_each_candidate(
    rules: &mut IgnoreRules,
    walk_root: &Path,
    cancel: Option<&Arc<AtomicBool>>,
    emit: &mut (impl FnMut(FileCandidate) -> bool + ?Sized),
) -> bool {
    let cancelled = || cancel.is_some_and(|flag| flag.load(AtomicOrdering::Relaxed));
    if let Some(candidate) = candidate_from_path(&rules.root, walk_root, true)
        && !emit(candidate)
    {
        return false;
    }
    let mut directories = VecDeque::from([walk_root.to_path_buf()]);
    while let Some(directory) = directories.pop_front() {
        if cancelled() {
            return false;
        }
        let Ok(children) = std::fs::read_dir(&directory) else { continue };
        let mut children = children
            .flatten()
            .filter_map(|child| Some((child.file_name(), child.file_type().ok()?)))
            .filter(|(_, file_type)| file_type.is_dir() || file_type.is_file())
            .collect::<Vec<_>>();
        children.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));
        for (name, file_type) in children {
            if cancelled() {
                return false;
            }
            let path = directory.join(name);
            let is_dir = file_type.is_dir();
            if rules.is_ignored(&path, is_dir) {
                continue;
            }
            if let Some(candidate) = candidate_from_path(&rules.root, &path, is_dir)
                && !emit(candidate)
            {
                return false;
            }
            if is_dir {
                directories.push_back(path);
            }
        }
    }
    true
}

fn candidate_from_path(root: &Path, path: &Path, is_dir: bool) -> Option<FileCandidate> {
    let rel_str = normalize_relative_path(root, path)?;
    let depth = rel_str.matches('/').count();
    let rel_path = if is_dir { ensure_dir_suffix(rel_str) } else { rel_str };
    let rel_path_lower = rel_path.to_lowercase();
    let basename_lower = candidate_basename(&rel_path).to_lowercase();

    Some(FileCandidate { rel_path, rel_path_lower, basename_lower, depth })
}

fn normalize_relative_path(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let rel_str = rel.to_string_lossy().replace('\\', "/");
    (!rel_str.is_empty()).then_some(rel_str)
}

fn ensure_dir_suffix(mut rel_path: String) -> String {
    if !rel_path.ends_with('/') {
        rel_path.push('/');
    }
    rel_path
}

fn candidate_basename(rel_path: &str) -> &str {
    let trimmed = rel_path.trim_end_matches('/');
    trimmed.rsplit('/').next().unwrap_or(trimmed)
}

impl ScanOverrides {
    fn record_change(&mut self, change: &FileIndexChange) {
        match change {
            FileIndexChange::Upsert(candidate) => {
                self.exact_paths.insert(candidate.rel_path.clone());
            }
            FileIndexChange::RemoveExact { rel_path } => {
                self.exact_paths.insert(rel_path.clone());
            }
            FileIndexChange::RemovePrefix { rel_prefix } => {
                self.blocked_prefixes.push(rel_prefix.clone());
            }
        }
    }

    fn blocks(&self, rel_path: &str) -> bool {
        self.exact_paths.contains(rel_path)
            || self.blocked_prefixes.iter().any(|prefix| rel_path.starts_with(prefix))
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    /// Holds matcher delivery at the channel boundary while the application creates real requests.
    pub(crate) struct HeldMatcher {
        _index_rx: Receiver<FileIndexMatcherCommand>,
        query_rx: Receiver<MentionMatchRequest>,
    }
    impl HeldMatcher {
        pub(crate) fn install(app: &mut App) -> Self {
            let (index_tx, index_rx) = mpsc::sync_channel(MATCHER_INDEX_QUEUE_CAPACITY);
            let (query_tx, query_rx) = mpsc::channel();
            app.file_index.matcher =
                Some(FileIndexMatcherHandle { index_tx, query_tx, waker: MatcherWaker(None) });
            Self { _index_rx: index_rx, query_rx }
        }
        pub(crate) fn request(&self) -> MentionMatchRequest {
            self.query_rx.recv_timeout(Duration::from_secs(5)).expect("real mention request")
        }
        pub(crate) fn has_no_request(&self) -> bool {
            matches!(self.query_rx.try_recv(), Err(TryRecvError::Empty))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_sent_event_wakes_the_ui_loop_even_before_it_waits() {
        let (tx, rx) = event_channel();
        tx.send(FileIndexEvent::RebuildRequested { generation: 1 }).unwrap();
        tokio::time::timeout(Duration::from_secs(5), tx.woken())
            .await
            .expect("a send made before the loop waits still wakes it");
        assert!(matches!(rx.try_recv(), Ok(FileIndexEvent::RebuildRequested { generation: 1 })));
    }
    use crate::app::{App, input::mention};
    use std::time::{Duration, Instant};

    fn app_with_temp_files(files: &[&str]) -> (App, tempfile::TempDir) {
        let tmp = tempfile::tempdir().expect("tempdir");
        // Canonicalize so the watcher root matches the paths reported by FSEvents
        // on macOS (where /tmp is a symlink to /private/tmp).
        let canonical = tmp.path().canonicalize().expect("canonicalize tempdir");
        for file in files {
            let path = canonical.join(file);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("create parent");
            }
            std::fs::write(&path, "").expect("write file");
        }
        let mut app = App::test_default();
        app.cwd_raw = canonical.to_string_lossy().into_owned();
        (app, tmp)
    }

    fn wait_for(app: &mut App, timeout: Duration, mut predicate: impl FnMut(&App) -> bool) {
        let start = Instant::now();
        while start.elapsed() < timeout {
            drain_events(app);
            if predicate(app) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        drain_events(app);
        assert!(
            predicate(app),
            "condition not met before timeout; candidates={:?}, index={:?}",
            app.mention.as_ref().map(|m| m
                .candidates
                .iter()
                .map(|c| &c.rel_path)
                .collect::<Vec<_>>()),
            app.file_index.entries.keys().collect::<Vec<_>>()
        );
    }

    fn candidate(rel_path: &str) -> FileCandidate {
        FileCandidate {
            rel_path: rel_path.to_owned(),
            rel_path_lower: rel_path.to_lowercase(),
            basename_lower: candidate_basename(rel_path).to_lowercase(),
            depth: rel_path.trim_end_matches('/').matches('/').count(),
        }
    }

    #[test]
    fn candidate_walk_respects_root_and_nested_gitignore_files() {
        let (app, _tmp) = app_with_temp_files(&[
            ".git/marker",
            ".gitignore",
            "ignored.rs",
            "visible.rs",
            "src/.gitignore",
            "src/hidden.rs",
            "src/visible.rs",
        ]);
        let root = PathBuf::from(app.cwd_raw);
        std::fs::write(root.join(".gitignore"), "ignored.rs\n").expect("write root gitignore");
        std::fs::write(root.join("src/.gitignore"), "hidden.rs\n").expect("write nested gitignore");
        let mut paths = Vec::new();

        assert!(for_each_candidate(
            &mut IgnoreRules::new(&root, true),
            &root,
            None,
            &mut |candidate| {
                paths.push(candidate.rel_path);
                true
            },
        ));

        assert!(paths.iter().any(|path| path == "visible.rs"));
        assert!(paths.iter().any(|path| path == "src/visible.rs"));
        assert!(!paths.iter().any(|path| path == "ignored.rs"), "paths: {paths:?}");
        assert!(!paths.iter().any(|path| path == "src/hidden.rs"), "paths: {paths:?}");
    }

    fn paths_on_disk(dir: &Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                paths_on_disk(&path, found);
            }
            found.push(path);
        }
    }

    fn scanned_paths(root: &Path, walk_root: &Path, respect_gitignore: bool) -> BTreeSet<String> {
        let mut paths = BTreeSet::new();
        let mut rules = IgnoreRules::new(root, respect_gitignore);
        for_each_candidate(&mut rules, walk_root, None, &mut |candidate| {
            paths.insert(candidate.rel_path);
            true
        });
        paths
    }

    /// The watcher checks single paths and walks subtrees, so both must agree
    /// with the full scan or live updates would add or lose rows.
    #[test]
    fn single_path_checks_and_subtree_walks_agree_with_the_full_scan() {
        let (app, _tmp) = app_with_temp_files(&[
            ".git/info/exclude",
            "work/top.rs",
            "work/parent-ignored.rs",
            "work/excluded.rs",
            "work/target/out.o",
            "work/target/kept.rs",
            "work/src/target/out.o",
            "work/src/a.log",
            "work/src/keep.log",
            "work/src/deep/a.log",
            "work/src/deep/anchored.rs",
            "work/anchored.rs",
            "work/plain/dot-ignored.rs",
            "work/plain/ok file.rs",
            "work/nested/.git/HEAD",
            "work/nested/lib.rs",
            "work/nested/top.rs",
            "work/nested/gen/out.rs",
        ]);
        let repo = PathBuf::from(app.cwd_raw);
        let root = repo.join("work");
        for (file, rules) in [
            (".gitignore", "parent-ignored.rs\nwork/nested/top.rs\n"),
            (".git/info/exclude", "excluded.rs\n"),
            ("work/.gitignore", "target/\n*.log\n/anchored.rs\n"),
            ("work/src/.gitignore", "!keep.log\n"),
            ("work/plain/.ignore", "dot-ignored.rs\n"),
            ("work/nested/.gitignore", "gen/\n"),
        ] {
            std::fs::write(repo.join(file), rules).unwrap();
        }
        let mut on_disk = Vec::new();
        paths_on_disk(&root, &mut on_disk);

        for respect_gitignore in [true, false] {
            let scanned = scanned_paths(&root, &root, respect_gitignore);
            assert!(scanned.contains("src/deep/anchored.rs"));
            assert!(scanned.contains("src/keep.log"));
            assert!(!scanned.contains("plain/dot-ignored.rs"));
            for ignored in ["target/kept.rs", "src/a.log", "anchored.rs", "excluded.rs"] {
                assert_eq!(scanned.contains(ignored), !respect_gitignore, "{ignored}");
            }
            let mut visibility = PathVisibility::new(&root, respect_gitignore);
            for path in &on_disk {
                let is_dir = path.is_dir();
                let rel_path = candidate_from_path(&root, path, is_dir).unwrap().rel_path;
                let visible = visibility.is_visible(path, is_dir);
                assert_eq!(visible, scanned.contains(&rel_path), "{respect_gitignore} {rel_path}");
                if visible && is_dir {
                    let below =
                        scanned.iter().filter(|scanned| scanned.starts_with(&rel_path)).cloned();
                    assert_eq!(
                        scanned_paths(&root, path, respect_gitignore),
                        below.collect::<BTreeSet<_>>(),
                        "{respect_gitignore} {rel_path}"
                    );
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn notifications_through_links_add_no_rows() {
        use notify::event::{CreateKind, EventKind};
        let (mut app, _tmp) = app_with_temp_files(&["real/file.rs", "keep.rs"]);
        let root = PathBuf::from(&app.cwd_raw);
        load_fixture_index(&mut app, false);
        std::os::unix::fs::symlink(root.join("real"), root.join("link")).unwrap();
        std::os::unix::fs::symlink(root.join("keep.rs"), root.join("alias.rs")).unwrap();
        for path in ["link", "link/file.rs", "alias.rs"] {
            apply_notifications(
                &mut app,
                vec![watch_event(EventKind::Create(CreateKind::Any), &[root.join(path)])],
            );
        }
        query_paths(&mut app, "rs", &["keep.rs", "real/file.rs"]);
    }

    #[test]
    fn directories_created_together_are_walked_once() {
        use notify::event::{CreateKind, EventKind};
        let (app, _tmp) = app_with_temp_files(&["fresh/deep/deeper/new.rs"]);
        let root = PathBuf::from(&app.cwd_raw);
        let paths = ["fresh/deep/deeper/new.rs", "fresh/deep", "fresh", "fresh/deep/deeper"]
            .map(|p| root.join(p));
        let events = normalize_watch_events(
            &root,
            1,
            false,
            paths.map(|path| Ok(watch_event(EventKind::Create(CreateKind::Any), &[path]))),
        );
        let added = events
            .into_iter()
            .flat_map(|event| match event {
                FileIndexEvent::FsBatch { changes, .. } => changes,
                _ => panic!("a created directory needs no rebuild"),
            })
            .filter_map(|change| match change {
                FileIndexChange::Upsert(candidate) => Some(candidate.rel_path),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            added,
            ["fresh/", "fresh/deep/", "fresh/deep/deeper/", "fresh/deep/deeper/new.rs"]
        );
    }

    #[test]
    fn a_new_session_is_indexed_once_the_welcome_animation_ends() {
        let connected = Instant::now();
        let (mut app, _) =
            crate::app::test_support::welcome_lifecycle_app(connected, true, Some(false));
        let (files, _tmp) = app_with_temp_files(&["ready.rs"]);
        app.cwd_raw = files.cwd_raw;
        request_start(&mut app);
        let at = |app: &mut App, millis| {
            let now = connected + Duration::from_millis(millis);
            let live = crate::ui::ferris_hello_live(app, now);
            start_when_due(app, live);
            app.file_index.status
        };
        for millis in [0, 600, 1_199] {
            assert_eq!(at(&mut app, millis), FileIndexStatus::NotStarted);
        }
        ignore_policy_changed(&mut app);
        assert_eq!(at(&mut app, 1_199), FileIndexStatus::NotStarted, "a setting starts nothing");
        assert_eq!(at(&mut app, 1_200), FileIndexStatus::Scanning);
        let generation = app.file_index.generation;
        at(&mut app, 1_300);
        assert_eq!(app.file_index.generation, generation, "the index starts once");
        query_paths(&mut app, "ready", &["ready.rs"]);
    }

    #[test]
    fn a_mention_starts_the_index_during_the_welcome_animation() {
        let (mut app, _tmp) = app_with_temp_files(&["ready.rs"]);
        request_start(&mut app);
        start_when_due(&mut app, true);
        assert_eq!(app.file_index.status, FileIndexStatus::NotStarted);
        app.input.set_text("@ready");
        mention::activate(&mut app);
        start_when_due(&mut app, true);
        wait_for(&mut app, Duration::from_secs(10), |app| visible_paths(app) == ["ready.rs"]);
    }

    #[test]
    fn matcher_entries_repair_lookup_after_swap_remove() {
        let mut entries = MatcherEntries::default();
        entries.upsert(candidate("a.rs"));
        entries.upsert(candidate("b.rs"));
        entries.upsert(candidate("c.rs"));

        assert!(entries.remove_exact("b.rs"));
        entries.upsert(candidate("c.rs"));
        assert!(entries.remove_exact("c.rs"));

        let remaining =
            entries.iter().map(|candidate| candidate.rel_path.as_str()).collect::<Vec<_>>();
        assert_eq!(remaining, vec!["a.rs"]);
        assert_eq!(entries.len(), 1);
    }

    fn mention_matcher_paths(matcher: &mut MentionMatcher, query: &str) -> Vec<String> {
        matcher.set_query(query);
        let deadline = Instant::now() + Duration::from_secs(5);
        while matcher.tick(NUCLEO_QUERY_TICK_MS).running {
            assert!(Instant::now() < deadline, "matcher query did not finish: {query}");
        }
        matcher.candidates(MAX_CANDIDATES).into_iter().map(|candidate| candidate.rel_path).collect()
    }

    fn send_index_events(app: &mut App, events: impl IntoIterator<Item = FileIndexEvent>) {
        for event in events {
            app.file_index_event_tx.send(event).unwrap();
            drain_events(app);
        }
    }
    fn load_fixture_index(app: &mut App, respect: bool) {
        reset(app);
        app.file_index.root = Some(PathBuf::from(&app.cwd_raw));
        app.file_index.respect_gitignore = respect;
        app.file_index.status = FileIndexStatus::Scanning;
        let (tx, rx) = event_channel();
        run_scan_with_limit(
            Path::new(&app.cwd_raw),
            app.file_index.generation,
            respect,
            &Arc::new(AtomicBool::new(false)),
            &tx,
            MAX_INDEX_ENTRIES,
        );
        drop(tx);
        send_index_events(app, rx);
    }
    fn visible_paths(app: &App) -> Vec<String> {
        let mut paths = app
            .mention
            .as_ref()
            .map(|m| m.candidates.iter().map(|c| c.rel_path.clone()).collect::<Vec<_>>())
            .unwrap_or_default();
        paths.sort();
        paths
    }
    fn query_paths(app: &mut App, query: &str, expected: &[&str]) {
        mention::deactivate(app);
        app.input.set_text(&format!("@{query}"));
        mention::activate(app);
        let expected = expected.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>();
        wait_for(app, Duration::from_secs(10), |a| {
            visible_paths(a) == expected
                && a.mention.as_ref().is_some_and(|m| {
                    m.placeholder_message().is_none_or(|s| s.starts_with("No match"))
                })
        });
        assert_eq!(visible_paths(app), expected);
    }
    fn confirm_path(app: &mut App, path: &str) {
        let target = app
            .mention
            .as_ref()
            .unwrap()
            .candidates
            .iter()
            .position(|c| c.rel_path == path)
            .unwrap();
        for _ in 0..target {
            mention::move_down(app);
        }
        mention::confirm_selection(app);
        assert_eq!(app.input.text(), format!("@'{path}' "));
    }
    fn watch_event(kind: notify::EventKind, paths: &[PathBuf]) -> notify::Event {
        let mut event = notify::Event::new(kind);
        event.paths = paths.to_vec();
        event
    }
    fn apply_notifications(app: &mut App, events: Vec<notify::Event>) {
        let root = PathBuf::from(&app.cwd_raw);
        let normalized = normalize_watch_events(
            &root,
            app.file_index.generation,
            app.file_index.respect_gitignore,
            events.into_iter().map(Ok),
        );
        send_index_events(app, normalized);
    }
    #[test]
    fn stale_index_events_preserve_current_content_and_accept_current_changes() {
        for kind in ["scan", "finish", "filesystem", "rebuild"] {
            let (mut app, _tmp) = app_with_temp_files(&["current.rs"]);
            load_fixture_index(&mut app, false);
            let stale = app.file_index.generation;
            load_fixture_index(&mut app, false);
            query_paths(&mut app, "rs", &["current.rs"]);
            let draft = app.input.text();
            let generation = app.file_index.generation;
            let event = match kind {
                "scan" => FileIndexEvent::ScanBatch {
                    generation: stale,
                    entries: vec![candidate("obsolete.rs")],
                },
                "finish" => FileIndexEvent::ScanFinished { generation: stale, limited: true },
                "filesystem" => FileIndexEvent::FsBatch {
                    generation: stale,
                    changes: vec![
                        FileIndexChange::RemoveExact { rel_path: "current.rs".into() },
                        FileIndexChange::Upsert(candidate("obsolete.rs")),
                    ],
                },
                _ => FileIndexEvent::RebuildRequested { generation: stale },
            };
            send_index_events(&mut app, [event]);
            assert_eq!(visible_paths(&app), ["current.rs"]);
            assert_eq!(app.input.text(), draft);
            if kind == "finish" {
                query_paths(&mut app, "zzzz", &[]);
                assert!(
                    !app.mention.as_ref().unwrap().placeholder_message().unwrap().contains("first"),
                    "stale completion must not mark the current complete index as partial"
                );
            }
            send_index_events(
                &mut app,
                [FileIndexEvent::FsBatch {
                    generation,
                    changes: vec![FileIndexChange::Upsert(candidate("new.rs"))],
                }],
            );
            query_paths(&mut app, "rs", &["current.rs", "new.rs"]);
            confirm_path(&mut app, "new.rs");
        }
    }
    #[test]
    fn live_removal_blocks_late_scan_rows_without_losing_siblings_or_recreation() {
        for directory in [false, true] {
            let (mut app, _tmp) = app_with_temp_files(&["src/old.rs", "src-extra/keep.rs"]);
            load_fixture_index(&mut app, false);
            app.file_index.status = FileIndexStatus::Scanning;
            let generation = app.file_index.generation;
            let removal = if directory {
                FileIndexChange::RemovePrefix { rel_prefix: "src/".into() }
            } else {
                FileIndexChange::RemoveExact { rel_path: "src/old.rs".into() }
            };
            send_index_events(
                &mut app,
                [
                    FileIndexEvent::FsBatch { generation, changes: vec![removal] },
                    FileIndexEvent::ScanBatch {
                        generation,
                        entries: vec![candidate("src/old.rs"), candidate("late.rs")],
                    },
                    FileIndexEvent::ScanFinished { generation, limited: false },
                ],
            );
            query_paths(&mut app, "rs", &["late.rs", "src-extra/keep.rs"]);
            send_index_events(
                &mut app,
                [FileIndexEvent::FsBatch {
                    generation,
                    changes: vec![FileIndexChange::Upsert(candidate("src/old.rs"))],
                }],
            );
            query_paths(&mut app, "rs", &["late.rs", "src-extra/keep.rs", "src/old.rs"]);
            confirm_path(&mut app, "src/old.rs");
        }
    }
    #[test]
    fn matcher_mutations_preserve_searchable_survivors_and_recreated_paths() {
        let mut matcher = MentionMatcher::default();
        matcher.reset(vec![
            candidate("src/old.rs"),
            candidate("src-extra/keep.rs"),
            candidate("other.rs"),
        ]);
        assert!(mention_matcher_paths(&mut matcher, "rs").contains(&"src/old.rs".into()));
        matcher.apply_change_batch(vec![
            FileIndexChange::RemoveExact { rel_path: "other.rs".into() },
            FileIndexChange::RemovePrefix { rel_prefix: "src/".into() },
        ]);
        assert_eq!(mention_matcher_paths(&mut matcher, "rs"), ["src-extra/keep.rs"]);
        matcher.apply_change_batch(vec![FileIndexChange::Upsert(candidate("src/new.rs"))]);
        let mut paths = mention_matcher_paths(&mut matcher, "rs");
        paths.sort();
        assert_eq!(paths, ["src-extra/keep.rs", "src/new.rs"]);
        assert_eq!(mention_matcher_paths(&mut matcher, "old"), Vec::<String>::new());
        assert_eq!(mention_matcher_paths(&mut matcher, "new"), ["src/new.rs"]);
    }
    #[test]
    fn incremental_matcher_searches_real_directory_and_spaced_path_candidates() {
        let (app, tmp) = app_with_temp_files(&["root.rs", "docs/my folder/read me.md", "xyz.bin"]);
        let root = Path::new(&app.cwd_raw);
        let mut matcher = MentionMatcher::default();
        let mut scanned = Vec::new();
        for_each_candidate(&mut IgnoreRules::new(root, false), root, None, &mut |candidate| {
            scanned.push(candidate);
            true
        });
        matcher.upsert_scan_batch(scanned);
        assert_eq!(mention_matcher_paths(&mut matcher, "root"), ["root.rs"]);
        let mut directories = mention_matcher_paths(&mut matcher, "docs");
        directories.sort();
        assert_eq!(directories, ["docs/", "docs/my folder/", "docs/my folder/read me.md"]);
        assert_eq!(mention_matcher_paths(&mut matcher, "read me"), ["docs/my folder/read me.md"]);
        std::fs::write(tmp.path().join("new.rs"), "").unwrap();
        let created = [root.join("new.rs")];
        matcher.apply_change_batch(collect_path_changes(root, false, &created, &created));
        let mut paths = mention_matcher_paths(&mut matcher, "rs");
        paths.sort();
        assert_eq!(paths, ["new.rs", "root.rs"]);
        assert_eq!(mention_matcher_paths(&mut matcher, "read"), ["docs/my folder/read me.md"]);
        assert_eq!(mention_matcher_paths(&mut matcher, "read me"), ["docs/my folder/read me.md"]);
        assert_eq!(mention_matcher_paths(&mut matcher, "new"), ["new.rs"]);
    }
    #[test]
    fn matcher_ranking_preserves_depth_explicit_prefix_and_equal_depth_relevance() {
        for (query, preferred, rival) in [
            (
                "supabase error module",
                "docs/supabase error module.md",
                "tester/node_modules/@supabase/auth-js/dist/module/lib/errors.js",
            ),
            (
                "tester/node_modules",
                "tester/node_modules/@supabase/auth-js/dist/module/lib/errors.js",
                "docs/tester/node_modules note.md",
            ),
            ("rs", "zzzzzz/rs-long-helper.txt", "a/xrs.txt"),
        ] {
            let mut matcher = MentionMatcher::default();
            matcher.reset(vec![candidate(rival), candidate(preferred)]);
            let paths = mention_matcher_paths(&mut matcher, query);
            let first = paths
                .iter()
                .position(|p| p == preferred)
                .unwrap_or_else(|| panic!("missing preferred {preferred} for {query}: {paths:?}"));
            let second = paths
                .iter()
                .position(|p| p == rival)
                .unwrap_or_else(|| panic!("missing rival {rival} for {query}: {paths:?}"));
            assert!(first < second, "{query}: {paths:?}");
        }
    }
    #[test]
    fn matcher_queries_precede_backlog_and_deferred_mutations_remain_searchable() {
        let (index_tx, index_rx) = mpsc::channel();
        let (query_tx, query_rx) = mpsc::channel();
        let (tx, rx) = event_channel();
        let mut runtime = FileIndexMatcherRuntime::new(7, index_rx, query_rx, tx);
        runtime.reset(7, 1, vec![candidate("ready.rs")], FileIndexStatus::Scanning);
        for (version, path) in [(2, "later-one.rs"), (3, "later-two.rs")] {
            index_tx
                .send(FileIndexMatcherCommand::ScanBatch {
                    generation: 7,
                    index_version: version,
                    entries: vec![candidate(path)],
                })
                .unwrap();
        }
        for (sequence, query) in [(41, "obsolete"), (42, "ready")] {
            query_tx
                .send(MentionMatchRequest {
                    generation: 7,
                    index_version: 3,
                    sequence,
                    query: query.into(),
                })
                .unwrap();
        }
        assert!(runtime.handle_next_command());
        let FileIndexEvent::MatchResult(result) = rx.recv_timeout(Duration::from_secs(5)).unwrap()
        else {
            panic!("query result")
        };
        assert_eq!((result.generation, result.sequence, result.query.as_str()), (7, 42, "ready"));
        assert_eq!(
            result.candidates.iter().map(|c| c.rel_path.as_str()).collect::<Vec<_>>(),
            ["ready.rs"]
        );
        assert!(result.index_version < 3, "query must not wait for queued index work");
        assert!(rx.try_recv().is_err());
        runtime.handle_next_command();
        runtime.handle_next_command();
        query_tx
            .send(MentionMatchRequest {
                generation: 7,
                index_version: 3,
                sequence: 43,
                query: "later".into(),
            })
            .unwrap();
        runtime.handle_next_command();
        let FileIndexEvent::MatchResult(result) = rx.recv_timeout(Duration::from_secs(5)).unwrap()
        else {
            panic!("follow-up result")
        };
        let mut paths = result.candidates.iter().map(|c| c.rel_path.as_str()).collect::<Vec<_>>();
        paths.sort_unstable();
        assert_eq!(paths, ["later-one.rs", "later-two.rs"]);
        assert_eq!((result.generation, result.sequence, result.query.as_str()), (7, 43, "later"));
    }
    #[test]
    fn scan_streams_before_producer_completion_and_delivers_every_path_once() {
        let files =
            (0..SCAN_BATCH_SIZE + 2).map(|n| format!("nested/file-{n:03}.rs")).collect::<Vec<_>>();
        let refs = files.iter().map(String::as_str).collect::<Vec<_>>();
        let (app, _tmp) = app_with_temp_files(&refs);
        let root = PathBuf::from(&app.cwd_raw);
        let mut expected = files;
        expected.push("nested/".into());
        expected.sort();
        std::thread::scope(|scope| {
            let (tx, rx) = event_channel_with_capacity(0);
            let (release_tx, release_rx) = mpsc::channel();
            let scan_root = &root;
            let worker = scope.spawn(move || {
                let cancel = Arc::new(AtomicBool::new(false));
                let mut emitted = 0;
                run_scan_from(scan_root, 91, false, &cancel, &tx, MAX_INDEX_ENTRIES, |emit| {
                    for_each_candidate(
                        &mut IgnoreRules::new(scan_root, false),
                        scan_root,
                        None,
                        &mut |c| {
                            if emitted == SCAN_BATCH_SIZE
                                && release_rx.recv_timeout(Duration::from_secs(5)).is_err()
                            {
                                return false;
                            }
                            emitted += 1;
                            emit(c)
                        },
                    )
                });
            });
            let first = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let FileIndexEvent::ScanBatch { generation, entries } = first else {
                panic!("incremental batch before finish")
            };
            assert_eq!(generation, 91);
            assert!(!entries.is_empty());
            release_tx.send(()).unwrap();
            let mut paths = entries.into_iter().map(|c| c.rel_path).collect::<Vec<_>>();
            let mut finished = false;
            while !finished {
                match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
                    FileIndexEvent::ScanBatch { generation, entries } => {
                        assert_eq!(generation, 91);
                        paths.extend(entries.into_iter().map(|c| c.rel_path));
                    }
                    FileIndexEvent::ScanFinished { generation, limited } => {
                        assert_eq!(generation, 91);
                        assert!(!limited);
                        finished = true;
                    }
                    _ => panic!("scan event"),
                }
            }
            worker.join().unwrap();
            assert!(rx.try_recv().is_err());
            paths.sort();
            assert_eq!(paths, expected);
        });
        std::thread::scope(|scope| {
            let (tx, rx) = event_channel_with_capacity(0);
            let scan_root = &root;
            let worker = scope.spawn(move || {
                run_scan_with_limit(
                    scan_root,
                    92,
                    false,
                    &Arc::new(AtomicBool::new(false)),
                    &tx,
                    MAX_INDEX_ENTRIES,
                );
            });
            drop(rx);
            worker.join().unwrap();
        });
    }
    #[test]
    fn scan_limit_preserves_admitted_paths_and_distinguishes_partial_search() {
        for count in [2, 3, 4] {
            let names = ["alpha.rs", "beta.rs", "gamma.rs", "omega.rs"];
            let (mut app, _tmp) = app_with_temp_files(&names[..count]);
            reset(&mut app);
            app.file_index.root = Some(PathBuf::from(&app.cwd_raw));
            app.file_index.status = FileIndexStatus::Scanning;
            let generation = app.file_index.generation;
            let (tx, rx) = event_channel();
            run_scan_with_limit(
                Path::new(&app.cwd_raw),
                generation,
                false,
                &Arc::new(AtomicBool::new(false)),
                &tx,
                3,
            );
            drop(tx);
            send_index_events(&mut app, rx);
            let expected = &names[..count.min(3)];
            query_paths(&mut app, "rs", expected);
            confirm_path(&mut app, "alpha.rs");
            query_paths(&mut app, "zzzz", &[]);
            let guidance = app.mention.as_ref().unwrap().placeholder_message().unwrap();
            assert_eq!(guidance.contains("first"), count > 3);
            if count > 3 {
                send_index_events(
                    &mut app,
                    [FileIndexEvent::ScanFinished { generation, limited: false }],
                );
                query_paths(&mut app, "zzzz", &[]);
                assert!(
                    app.mention.as_ref().unwrap().placeholder_message().unwrap().contains("first")
                );
            }
            query_paths(&mut app, "rs", expected);
        }
    }

    #[test]
    fn a_limited_scan_keeps_every_shallow_path_and_drops_the_deepest() {
        let (app, _tmp) =
            app_with_temp_files(&["a/deep/deeper/one.rs", "a/deep/two.rs", "z/three.rs", "top.rs"]);
        let levels: [&[&str]; 4] = [
            &["a/", "top.rs", "z/"],
            &["a/deep/", "z/three.rs"],
            &["a/deep/deeper/", "a/deep/two.rs"],
            &["a/deep/deeper/one.rs"],
        ];
        let all = levels.concat();
        for limit in 1..=all.len() {
            let (tx, rx) = event_channel();
            run_scan_with_limit(
                Path::new(&app.cwd_raw),
                1,
                false,
                &Arc::new(AtomicBool::new(false)),
                &tx,
                limit,
            );
            drop(tx);
            let scanned = rx
                .into_iter()
                .flat_map(|event| match event {
                    FileIndexEvent::ScanBatch { entries, .. } => entries,
                    _ => Vec::new(),
                })
                .map(|candidate| candidate.rel_path)
                .collect::<Vec<_>>();
            assert_eq!(scanned, all[..limit]);
        }
    }
    /// Starts an owed rescan and returns its events instead of applying them.
    fn start_held_rescan(app: &mut App) -> Receiver<FileIndexEvent> {
        let (held_tx, held_rx) = event_channel();
        let live_tx = std::mem::replace(&mut app.file_index_event_tx, held_tx);
        let generation = app.file_index.generation;
        live_tx.send(FileIndexEvent::RebuildRequested { generation }).unwrap();
        drain_events(app);
        app.file_index_event_tx = live_tx;
        assert_eq!(app.file_index.status, FileIndexStatus::Scanning);
        held_rx
    }
    #[test]
    fn a_rescan_keeps_old_paths_searchable_until_it_ends() {
        let (mut app, tmp) = app_with_temp_files(&["old.rs", "keep.rs", "gone/old.rs"]);
        load_fixture_index(&mut app, false);
        std::fs::remove_file(tmp.path().join("old.rs")).unwrap();
        std::fs::write(tmp.path().join("new.rs"), "").unwrap();
        let rescan = start_held_rescan(&mut app);
        query_paths(&mut app, "rs", &["gone/old.rs", "keep.rs", "old.rs"]);
        let generation = app.file_index.generation;
        std::fs::remove_dir_all(tmp.path().join("gone")).unwrap();
        send_index_events(
            &mut app,
            [FileIndexEvent::FsBatch {
                generation,
                changes: vec![
                    FileIndexChange::RemovePrefix { rel_prefix: "gone/".into() },
                    FileIndexChange::Upsert(candidate("live.rs")),
                ],
            }],
        );
        query_paths(&mut app, "rs", &["keep.rs", "live.rs", "old.rs"]);
        send_index_events(&mut app, rescan);
        query_paths(&mut app, "rs", &["keep.rs", "live.rs", "new.rs"]);
        query_paths(&mut app, "old", &[]);
    }
    #[test]
    fn paths_awaiting_a_rescan_do_not_use_up_the_limit() {
        let (mut app, _tmp) = app_with_temp_files(&["one.rs", "two.rs"]);
        load_fixture_index(&mut app, false);
        app.file_index.entries = (0..MAX_INDEX_ENTRIES)
            .map(|n| candidate(&format!("old-{n}")))
            .map(|candidate| (candidate.rel_path.clone(), candidate))
            .collect();
        let rescan = start_held_rescan(&mut app);
        send_index_events(&mut app, rescan);
        assert_eq!(app.file_index.status, FileIndexStatus::Complete);
        assert_eq!(app.file_index.entries.keys().collect::<Vec<_>>(), ["one.rs", "two.rs"]);
    }
    #[test]
    fn reaching_the_limit_never_leads_to_another_scan() {
        let (mut app, _tmp) = app_with_temp_files(&["one.rs"]);
        load_fixture_index(&mut app, false);
        let generation = app.file_index.generation;
        app.file_index.last_scan_started_at = Some(Instant::now());
        app.file_index.status = FileIndexStatus::Scanning;
        send_index_events(
            &mut app,
            [
                FileIndexEvent::RebuildRequested { generation },
                FileIndexEvent::ScanFinished { generation, limited: true },
                FileIndexEvent::RebuildRequested { generation },
            ],
        );
        app.file_index.last_scan_started_at = None;
        drain_events(&mut app);
        assert_eq!(app.file_index.generation, generation);
        assert_eq!(app.file_index.status, FileIndexStatus::Limited);
        assert!(app.file_index.scan.is_none());
        query_paths(&mut app, "rs", &["one.rs"]);
    }

    #[test]
    fn normalized_creates_update_open_and_later_completion_without_duplicate_paths() {
        use notify::event::{CreateKind, DataChange, EventKind, ModifyKind};
        for open in [false, true] {
            let (mut app, tmp) = app_with_temp_files(&["keep.rs", ".gitignore"]);
            std::fs::create_dir(tmp.path().join(".git")).unwrap();
            std::fs::write(tmp.path().join(".gitignore"), "hidden.rs\n").unwrap();
            load_fixture_index(&mut app, true);
            if open {
                query_paths(&mut app, "rs", &["keep.rs"]);
            } else {
                app.input.set_text("untouched draft");
            }
            for name in ["first.rs", "second.rs", "hidden.rs"] {
                std::fs::write(tmp.path().join(name), "").unwrap();
            }
            let root = PathBuf::from(&app.cwd_raw);
            apply_notifications(
                &mut app,
                vec![
                    watch_event(
                        EventKind::Create(CreateKind::File),
                        &[root.join("first.rs"), root.join("second.rs"), root.join("hidden.rs")],
                    ),
                    watch_event(
                        EventKind::Modify(ModifyKind::Data(DataChange::Content)),
                        &[root.join("first.rs")],
                    ),
                ],
            );
            if open {
                wait_for(&mut app, Duration::from_secs(10), |a| {
                    visible_paths(a) == ["first.rs", "keep.rs", "second.rs"]
                });
                assert_eq!(app.input.text(), "@rs");
            } else {
                assert!(app.mention.is_none());
                assert_eq!(app.input.text(), "untouched draft");
                query_paths(&mut app, "rs", &["first.rs", "keep.rs", "second.rs"]);
            }
            confirm_path(&mut app, "second.rs");
        }
    }
    #[test]
    fn normalized_rename_shapes_replace_only_the_renamed_path_and_children() {
        use notify::event::{EventKind, ModifyKind, RenameMode};
        for shape in [
            "paired",
            "single-any",
            "single-any-reversed",
            "batch-any-reversed",
            "split",
            "split-reversed",
            "directory",
        ] {
            let directory = shape == "directory";
            let (mut app, _tmp) = app_with_temp_files(if directory {
                &["before/child.rs", "before-extra/keep.rs"]
            } else {
                &["before.rs", "keep.rs"]
            });
            load_fixture_index(&mut app, false);
            let root = PathBuf::from(&app.cwd_raw);
            let from = root.join(if directory { "before" } else { "before.rs" });
            let to = root.join(if directory { "after" } else { "after.rs" });
            std::fs::rename(&from, &to).unwrap();
            if shape == "paired" || directory {
                apply_notifications(
                    &mut app,
                    vec![watch_event(
                        EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
                        &[from, to],
                    )],
                );
            } else {
                let modes = if shape.contains("any") {
                    [RenameMode::Any, RenameMode::Any]
                } else {
                    [RenameMode::From, RenameMode::To]
                };
                let mut notifications = [(from, modes[0]), (to, modes[1])]
                    .into_iter()
                    .map(|(path, mode)| {
                        watch_event(EventKind::Modify(ModifyKind::Name(mode)), &[path])
                    })
                    .collect::<Vec<_>>();
                if shape.ends_with("reversed") {
                    notifications.reverse();
                }
                if shape.starts_with("batch") {
                    apply_notifications(&mut app, notifications);
                } else {
                    for notification in notifications {
                        apply_notifications(&mut app, vec![notification]);
                    }
                }
            }
            if directory {
                query_paths(&mut app, "rs", &["after/child.rs", "before-extra/keep.rs"]);
                confirm_path(&mut app, "after/child.rs");
            } else {
                query_paths(&mut app, "rs", &["after.rs", "keep.rs"]);
                confirm_path(&mut app, "after.rs");
            }
        }
    }
    #[test]
    fn watcher_chunking_preserves_generation_payloads_and_same_path_order() {
        let (mut app, _tmp) = app_with_temp_files(&["keep.rs"]);
        load_fixture_index(&mut app, false);
        let generation = app.file_index.generation;
        let mut changes = (0..SCAN_BATCH_SIZE - 1)
            .map(|n| FileIndexChange::Upsert(candidate(&format!("bulk-{n:03}.txt"))))
            .collect::<Vec<_>>();
        changes.push(FileIndexChange::Upsert(candidate("cross.rs")));
        changes.push(FileIndexChange::RemoveExact { rel_path: "cross.rs".into() });
        changes.push(FileIndexChange::Upsert(candidate("final.rs")));
        let events = chunk_fs_changes(generation, changes);
        let mut actual = Vec::new();
        for event in &events {
            let FileIndexEvent::FsBatch { generation: g, changes } = event else {
                panic!("filesystem batch")
            };
            assert_eq!(*g, generation);
            assert!(changes.len() <= SCAN_BATCH_SIZE);
            for c in changes {
                actual.push(match c {
                    FileIndexChange::Upsert(c) => format!("+{}", c.rel_path),
                    FileIndexChange::RemoveExact { rel_path } => format!("-{rel_path}"),
                    FileIndexChange::RemovePrefix { .. } => panic!("unexpected prefix change"),
                });
            }
        }
        let mut expected =
            (0..SCAN_BATCH_SIZE - 1).map(|n| format!("+bulk-{n:03}.txt")).collect::<Vec<_>>();
        expected.extend(["+cross.rs".into(), "-cross.rs".into(), "+final.rs".into()]);
        assert_eq!(actual, expected);
        send_index_events(&mut app, events);
        query_paths(&mut app, "rs", &["final.rs", "keep.rs"]);
        confirm_path(&mut app, "final.rs");
    }
    #[test]
    fn changed_ignore_rules_rebuild_visible_candidates_and_restore_unignored_paths() {
        use notify::event::{CreateKind, DataChange, EventKind, ModifyKind};
        let (mut app, tmp) = app_with_temp_files(&["target.rs", "keep.rs", ".gitignore"]);
        std::fs::create_dir(tmp.path().join(".git")).unwrap();
        load_fixture_index(&mut app, true);
        query_paths(&mut app, "rs", &["keep.rs", "target.rs"]);
        for hidden in [true, false] {
            std::fs::write(tmp.path().join(".gitignore"), if hidden { "target.rs\n" } else { "" })
                .unwrap();
            std::fs::write(tmp.path().join("new.rs"), "").unwrap();
            let root = PathBuf::from(&app.cwd_raw);
            apply_notifications(
                &mut app,
                vec![
                    watch_event(
                        EventKind::Modify(ModifyKind::Data(DataChange::Content)),
                        &[root.join(".gitignore")],
                    ),
                    watch_event(EventKind::Create(CreateKind::File), &[root.join("new.rs")]),
                ],
            );
            query_paths(
                &mut app,
                "rs",
                if hidden { &["keep.rs", "new.rs"] } else { &["keep.rs", "new.rs", "target.rs"] },
            );
            confirm_path(&mut app, if hidden { "new.rs" } else { "target.rs" });
        }
    }
    #[test]
    fn conflicting_watcher_notifications_follow_final_file_and_directory_state() {
        use notify::event::{CreateKind, EventKind, RemoveKind};
        for (directory, present, replacement_directory) in [
            (false, true, false),
            (false, false, false),
            (true, true, true),
            (true, false, false),
            (true, true, false),
            (false, true, true),
        ] {
            let names = if directory {
                vec!["target.rs/old.rs", "sibling.rs"]
            } else {
                vec!["target.rs", "sibling.rs"]
            };
            let (mut app, _tmp) = app_with_temp_files(&names);
            load_fixture_index(&mut app, false);
            let path = PathBuf::from(&app.cwd_raw).join("target.rs");
            if directory {
                std::fs::remove_file(path.join("old.rs")).unwrap();
                std::fs::remove_dir(&path).unwrap();
            } else {
                std::fs::remove_file(&path).unwrap();
            }
            if present {
                if replacement_directory {
                    std::fs::create_dir(&path).unwrap();
                    std::fs::write(path.join("new.rs"), "").unwrap();
                } else {
                    std::fs::write(&path, "replacement").unwrap();
                }
            }
            let remove = watch_event(
                EventKind::Remove(if directory { RemoveKind::Folder } else { RemoveKind::File }),
                std::slice::from_ref(&path),
            );
            let create = watch_event(
                EventKind::Create(if replacement_directory {
                    CreateKind::Folder
                } else {
                    CreateKind::File
                }),
                std::slice::from_ref(&path),
            );
            apply_notifications(
                &mut app,
                if present { vec![remove, create] } else { vec![create, remove] },
            );
            let expected = if !present {
                vec!["sibling.rs"]
            } else if replacement_directory {
                vec!["sibling.rs", "target.rs/", "target.rs/new.rs"]
            } else {
                vec!["sibling.rs", "target.rs"]
            };
            query_paths(&mut app, "rs", &expected);
            confirm_path(
                &mut app,
                if !present {
                    "sibling.rs"
                } else if replacement_directory {
                    "target.rs/new.rs"
                } else {
                    "target.rs"
                },
            );
        }
    }
    #[test]
    fn unavailable_matcher_index_channel_recovers_from_the_authoritative_snapshot() {
        for disconnected in [false, true] {
            let (mut app, _tmp) = app_with_temp_files(&["old.rs", "keep.rs"]);
            load_fixture_index(&mut app, false);
            query_paths(&mut app, "rs", &["keep.rs", "old.rs"]);
            mention::deactivate(&mut app);
            let generation = app.file_index.generation;
            let (index_tx, index_rx) = mpsc::sync_channel(MATCHER_INDEX_QUEUE_CAPACITY);
            let (query_tx, _query_rx) = mpsc::channel();
            if !disconnected {
                for _ in 0..MATCHER_INDEX_QUEUE_CAPACITY {
                    index_tx
                        .try_send(FileIndexMatcherCommand::ScanFinished {
                            generation,
                            index_version: app.file_index.index_version,
                            status: FileIndexStatus::Complete,
                        })
                        .unwrap();
                }
            }
            let receiver = if disconnected {
                drop(index_rx);
                None
            } else {
                Some(index_rx)
            };
            app.file_index.matcher =
                Some(FileIndexMatcherHandle { index_tx, query_tx, waker: MatcherWaker(None) });
            send_index_events(
                &mut app,
                [FileIndexEvent::FsBatch {
                    generation,
                    changes: vec![
                        FileIndexChange::RemoveExact { rel_path: "old.rs".into() },
                        FileIndexChange::Upsert(candidate("new.rs")),
                    ],
                }],
            );
            query_paths(&mut app, "rs", &["keep.rs", "new.rs"]);
            confirm_path(&mut app, "new.rs");
            drop(receiver);
        }
    }
    #[test]
    fn watch_filter_drops_ignored_and_git_paths_and_follows_rule_changes() {
        use notify::event::{CreateKind, DataChange, EventKind, ModifyKind};
        let (app, tmp) = app_with_temp_files(&[".git/index", "target/out.o", "src/keep.rs"]);
        std::fs::write(
            tmp.path().join(".gitignore"),
            "target/
",
        )
        .unwrap();
        let root = PathBuf::from(&app.cwd_raw);
        let mut filter = WatchPathFilter::new(&root, true);
        let modify = |paths: &[PathBuf]| {
            watch_event(EventKind::Modify(ModifyKind::Data(DataChange::Content)), paths)
        };
        assert!(filter.admit(modify(&[root.join("target/out.o")])).is_none());
        assert!(filter.admit(modify(&[root.join("target")])).is_none());
        assert!(filter.admit(modify(&[root.join(".git/index")])).is_none());
        let mixed = filter
            .admit(modify(&[root.join("target/out.o"), root.join("src/keep.rs")]))
            .expect("tracked path survives");
        assert_eq!(mixed.paths, [root.join("src/keep.rs")]);
        // An ignore file inside an ignored directory changes nothing visible.
        let nested =
            watch_event(EventKind::Create(CreateKind::File), &[root.join("target/.gitignore")]);
        assert!(filter.admit(nested).is_none());

        std::fs::write(tmp.path().join(".gitignore"), "").unwrap();
        assert!(filter.admit(modify(&[root.join(".gitignore")])).is_some());
        assert!(filter.admit(modify(&[root.join("target/out.o")])).is_some());

        let mut unfiltered = WatchPathFilter::new(&root, false);
        std::fs::write(
            tmp.path().join(".gitignore"),
            "target/
",
        )
        .unwrap();
        assert!(unfiltered.admit(modify(&[root.join("target/out.o")])).is_some());
        assert!(unfiltered.admit(modify(&[root.join(".git/index")])).is_none());
    }
    #[test]
    fn directory_notifications_update_subtrees_without_rebuilding() {
        use notify::event::{CreateKind, EventKind, ModifyKind};
        let (mut app, tmp) = app_with_temp_files(&["src/keep.rs", "other.rs"]);
        load_fixture_index(&mut app, false);
        let root = PathBuf::from(&app.cwd_raw);
        let generation = app.file_index.generation;
        let modified = normalize_watch_events(
            &root,
            generation,
            false,
            [Ok(watch_event(EventKind::Modify(ModifyKind::Any), &[root.join("src")]))],
        );
        assert!(modified.is_empty(), "a modified directory reports nothing on its own");

        std::fs::create_dir_all(tmp.path().join("fresh/deep")).unwrap();
        std::fs::write(tmp.path().join("fresh/deep/new.rs"), "").unwrap();
        let created = normalize_watch_events(
            &root,
            generation,
            false,
            [Ok(watch_event(EventKind::Create(CreateKind::Any), &[root.join("fresh")]))],
        );
        assert!(
            created.iter().all(|event| matches!(event, FileIndexEvent::FsBatch { .. })),
            "a created directory is indexed incrementally"
        );
        send_index_events(&mut app, created);
        assert_eq!(app.file_index.generation, generation);
        assert!(app.file_index.entries.contains_key("fresh/deep/"));
        assert!(app.file_index.entries.contains_key("src/keep.rs"));
        query_paths(&mut app, "new", &["fresh/deep/new.rs"]);
    }
    #[test]
    fn rebuild_requests_coalesce_into_one_rescan_per_interval() {
        let (mut app, _tmp) = app_with_temp_files(&["keep.rs"]);
        load_fixture_index(&mut app, false);
        let (cancel, generation) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU64::new(0)));
        generation.store(app.file_index.generation, AtomicOrdering::Relaxed);
        app.file_index.watch =
            Some(FileIndexWatchHandle { cancel, generation: Arc::clone(&generation) });
        app.file_index.last_scan_started_at = Some(Instant::now());
        let first = app.file_index.generation;
        send_index_events(&mut app, [FileIndexEvent::RebuildRequested { generation: first }]);
        send_index_events(&mut app, [FileIndexEvent::RebuildRequested { generation: first }]);
        assert_eq!(app.file_index.generation, first, "rescan waits for the interval");

        app.file_index.last_scan_started_at = Instant::now().checked_sub(MIN_RESCAN_INTERVAL);
        drain_events(&mut app);
        let second = app.file_index.generation;
        assert_eq!(second, first + 1, "owed requests run as one rescan");
        assert_eq!(generation.load(AtomicOrdering::Relaxed), second, "the watcher follows");
        assert!(app.file_index.watch.is_some(), "the watcher keeps running");
        drain_events(&mut app);
        assert_eq!(app.file_index.generation, second);
        query_paths(&mut app, "rs", &["keep.rs"]);
    }
    #[test]
    fn a_query_read_before_its_rescan_command_is_still_answered() {
        for replaces_a_running_query in [false, true] {
            let (index_tx, index_rx) = mpsc::sync_channel(MATCHER_INDEX_QUEUE_CAPACITY);
            let (_query_tx, query_rx) = mpsc::channel();
            let (event_tx, event_rx) = event_channel();
            let mut matcher = FileIndexMatcherRuntime::new(1, index_rx, query_rx, event_tx);
            matcher.reset(1, 1, vec![candidate("keep.rs")], FileIndexStatus::Complete);
            index_tx
                .send(FileIndexMatcherCommand::Rescan { generation: 2, index_version: 2 })
                .unwrap();
            let request = |generation, sequence| MentionMatchRequest {
                generation,
                index_version: 2,
                sequence,
                query: "keep".to_owned(),
            };
            if replaces_a_running_query {
                matcher
                    .complete_query(CoalescedQuery { request: request(2, 7), replaced_queries: 1 });
            } else {
                matcher.handle_query(request(2, 7));
            }
            let Ok(FileIndexEvent::MatchResult(result)) = event_rx.try_recv() else {
                panic!("the query was dropped");
            };
            assert_eq!((result.generation, result.sequence), (2, 7));
            assert_eq!(result.candidates.len(), 1);

            matcher.handle_query(request(1, 8));
            assert!(
                event_rx.try_recv().is_err(),
                "a query of an ended generation stays unanswered"
            );
        }
    }
    #[test]
    fn watcher_overload_rebuilds_searchable_contents_and_rejects_old_events() {
        use notify::event::{DataChange, EventKind, ModifyKind};
        for callback_overflow in [false, true] {
            let (mut app, _tmp) = app_with_temp_files(&["old.rs", "keep.rs"]);
            load_fixture_index(&mut app, false);
            query_paths(&mut app, "rs", &["keep.rs", "old.rs"]);
            let root = PathBuf::from(&app.cwd_raw);
            std::fs::remove_file(root.join("old.rs")).unwrap();
            std::fs::write(root.join("new.rs"), "").unwrap();
            let generation = app.file_index.generation;
            let (watch_tx, watch_rx) = mpsc::channel();
            if !callback_overflow {
                for _ in 0..WATCH_EVENT_QUEUE_CAPACITY {
                    watch_tx
                        .send(Ok(watch_event(
                            EventKind::Modify(ModifyKind::Data(DataChange::Content)),
                            &[root.join("keep.rs")],
                        )))
                        .unwrap();
                }
            }
            drop(watch_tx);
            let (tx, rx) = event_channel();
            run_watch_loop(
                &root,
                &AtomicU64::new(generation),
                false,
                &AtomicBool::new(false),
                &AtomicBool::new(callback_overflow),
                &watch_rx,
                &tx,
            );
            drop(tx);
            send_index_events(&mut app, rx);
            query_paths(&mut app, "rs", &["keep.rs", "new.rs"]);
            send_index_events(
                &mut app,
                [
                    FileIndexEvent::ScanBatch { generation, entries: vec![candidate("old.rs")] },
                    FileIndexEvent::FsBatch {
                        generation,
                        changes: vec![FileIndexChange::RemoveExact { rel_path: "new.rs".into() }],
                    },
                ],
            );
            query_paths(&mut app, "rs", &["keep.rs", "new.rs"]);
            confirm_path(&mut app, "new.rs");
        }
    }
}
