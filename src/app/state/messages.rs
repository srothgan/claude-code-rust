// SPDX-License-Identifier: Apache-2.0

use super::block_cache::BlockCache;
use super::tool_call_info::ToolCallInfo;
use super::types::MessageUsage;
use crate::agent::model;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static NEXT_TRANSCRIPT_ID: AtomicU64 = AtomicU64::new(1);

fn next_transcript_id() -> u64 {
    NEXT_TRANSCRIPT_ID.fetch_add(1, Ordering::Relaxed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChatMessageId(u64);

impl ChatMessageId {
    #[must_use]
    pub fn new() -> Self {
        Self(next_transcript_id())
    }
}

impl Default for ChatMessageId {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MessageBlockId(u64);

impl MessageBlockId {
    #[must_use]
    pub fn new() -> Self {
        Self(next_transcript_id())
    }
}

impl Default for MessageBlockId {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HistoryOutputId {
    Message(ChatMessageId),
    AssistantLabel(ChatMessageId),
    AssistantThinking(ChatMessageId),
    AssistantDuration(ChatMessageId),
    AssistantPadding(ChatMessageId),
    Block(MessageBlockId),
    ToolCall(String),
    ToolInteraction(String),
    /// The notice above a purge replay that left earlier rows out of scrollback.
    ScrollbackCut,
}

pub struct ChatMessage {
    pub timing: crate::app::presentation::MessageTiming,
    pub id: ChatMessageId,
    pub role: MessageRole,
    pub blocks: Vec<MessageBlock>,
    pub usage: Option<MessageUsage>,
    /// Reference link definitions of the whole message, for blocks that are laid out on their own.
    ///
    /// Derived from the text of `blocks`. Nothing else may write it.
    link_definitions: crate::markdown::LinkDefinitions,
}

impl ChatMessage {
    #[must_use]
    pub fn new(role: MessageRole, blocks: Vec<MessageBlock>, usage: Option<MessageUsage>) -> Self {
        let mut message = Self {
            id: ChatMessageId::new(),
            timing: crate::app::presentation::MessageTiming::observed(&role),
            role,
            blocks,
            usage,
            link_definitions: crate::markdown::LinkDefinitions::default(),
        };
        message.refresh_link_definitions();
        message
    }

    #[must_use]
    pub(crate) fn link_definitions(&self) -> &crate::markdown::LinkDefinitions {
        &self.link_definitions
    }

    /// Adds the reference link definitions written in `text`, reporting whether the set grew.
    pub(crate) fn add_link_definitions(&mut self, text: &str) -> bool {
        self.link_definitions.merge_from(text)
    }

    /// Collects the definitions of every text block, reporting whether that added any.
    ///
    /// A single text block resolves its own definitions as it is parsed. Streaming collects a
    /// block when a split completes it, which leaves out the block a response ends on and any
    /// block closed by a tool call. Collecting the whole message at turn end covers both.
    pub(crate) fn refresh_link_definitions(&mut self) -> bool {
        let texts = self
            .blocks
            .iter()
            .filter_map(|block| match block {
                MessageBlock::Text(block) => Some(block.text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        if texts.len() < 2 {
            return false;
        }
        let mut added = false;
        for text in texts {
            added |= self.link_definitions.merge_from(text);
        }
        added
    }

    #[must_use]
    /// A welcome card. `None` marks a value that is still loading: the
    /// subscription until the status snapshot arrives, the session id until
    /// the session connects.
    pub fn welcome(
        version: &str,
        subscription: Option<&str>,
        cwd: &str,
        session_id: Option<&str>,
    ) -> Self {
        Self::new(
            MessageRole::Welcome,
            vec![MessageBlock::Welcome(WelcomeBlock {
                id: MessageBlockId::new(),
                version: version.to_owned(),
                subscription: subscription.map(str::to_owned),
                cwd: cwd.to_owned(),
                session_id: session_id.map(str::to_owned),
                tip_seed: random_welcome_tip_seed(),
                cache: BlockCache::default(),
            })],
            None,
        )
    }
}

#[must_use]
pub fn hash_text_block_content(text: &str, trailing_spacing: TextBlockSpacing) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    trailing_spacing.hash(&mut hasher);
    hasher.finish()
}

#[must_use]
pub fn hash_welcome_block_content(block: &WelcomeBlock) -> u64 {
    let mut hasher = DefaultHasher::new();
    block.version.hash(&mut hasher);
    block.subscription.hash(&mut hasher);
    block.cwd.hash(&mut hasher);
    block.session_id.hash(&mut hasher);
    block.tip_seed.hash(&mut hasher);
    hasher.finish()
}

fn random_welcome_tip_seed() -> u64 {
    let mut hasher = DefaultHasher::new();
    SystemTime::now().duration_since(UNIX_EPOCH).ok().hash(&mut hasher);
    hasher.finish()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TextBlockSpacing {
    #[default]
    None,
    /// An internal cache split in the same source: insert no separator when joining.
    Continuation,
    ParagraphBreak,
}

impl TextBlockSpacing {
    pub(crate) fn append_source(self, existing: &mut String, text: &str) {
        if existing.is_empty() || text.is_empty() {
            existing.push_str(text);
            return;
        }

        if !text.starts_with('\n') {
            match self {
                TextBlockSpacing::None if !existing.ends_with('\n') => existing.push('\n'),
                TextBlockSpacing::ParagraphBreak if !existing.ends_with("\n\n") => {
                    if existing.ends_with('\n') {
                        existing.push('\n');
                    } else {
                        existing.push_str("\n\n");
                    }
                }
                TextBlockSpacing::None
                | TextBlockSpacing::Continuation
                | TextBlockSpacing::ParagraphBreak => {}
            }
        }

        existing.push_str(text);
    }

    #[must_use]
    pub fn blank_lines(self) -> usize {
        match self {
            Self::None | Self::Continuation => 0,
            Self::ParagraphBreak => 1,
        }
    }
}

pub struct TextBlock {
    pub id: MessageBlockId,
    pub source_message_uuids: Vec<String>,
    pub text: String,
    pub cache: BlockCache,
    /// Source relationship and visual spacing after this block.
    ///
    /// This is used when streaming splits one logical assistant message into
    /// multiple cached blocks inside paragraphs or at paragraph boundaries. Rendering consumes this
    /// metadata directly so spacing, height measurement, and scroll skipping all
    /// agree without mutating source text.
    pub trailing_spacing: TextBlockSpacing,
}

impl TextBlock {
    #[must_use]
    pub fn new(text: String) -> Self {
        Self::new_with_id(MessageBlockId::new(), text)
    }

    #[must_use]
    pub fn new_with_id(id: MessageBlockId, text: String) -> Self {
        Self {
            id,
            source_message_uuids: Vec::new(),
            text,
            cache: BlockCache::default(),
            trailing_spacing: TextBlockSpacing::None,
        }
    }

    #[must_use]
    pub fn from_complete(text: &str) -> Self {
        Self::new(text.to_owned())
    }

    #[must_use]
    pub fn with_source_message_uuid(mut self, source_message_uuid: Option<&str>) -> Self {
        self.add_source_message_uuid(source_message_uuid);
        self
    }

    #[must_use]
    pub fn with_source_message_uuids(mut self, source_message_uuids: Vec<String>) -> Self {
        for source_message_uuid in source_message_uuids {
            self.add_source_message_uuid(Some(&source_message_uuid));
        }
        self
    }

    pub fn add_source_message_uuid(&mut self, source_message_uuid: Option<&str>) -> bool {
        let Some(source_message_uuid) =
            source_message_uuid.map(str::trim).filter(|uuid| !uuid.is_empty())
        else {
            return false;
        };
        if self.source_message_uuids.iter().any(|uuid| uuid == source_message_uuid) {
            return false;
        }
        self.source_message_uuids.push(source_message_uuid.to_owned());
        true
    }

    #[must_use]
    pub fn has_source_message_uuid(&self, source_message_uuid: &str) -> bool {
        self.source_message_uuids.iter().any(|uuid| uuid == source_message_uuid)
    }

    #[must_use]
    pub fn with_trailing_spacing(mut self, trailing_spacing: TextBlockSpacing) -> Self {
        self.trailing_spacing = trailing_spacing;
        self
    }

    #[must_use]
    pub fn trailing_blank_lines(&self) -> usize {
        self.trailing_spacing.blank_lines()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RateLimitIncidentKey {
    pub rate_limit_type: Option<String>,
    pub limit_scope: Option<String>,
    pub resets_at_bucket: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum NoticeDedupKey {
    RateLimit(RateLimitIncidentKey),
    ApiRetry,
    ActiveTurnSubmissionBlocked,
}

pub struct NoticeBlock {
    pub id: MessageBlockId,
    pub severity: SystemSeverity,
    pub text: TextBlock,
    pub dedup_key: Option<NoticeDedupKey>,
}

impl NoticeBlock {
    #[must_use]
    pub fn new(severity: SystemSeverity, text: String) -> Self {
        Self { id: MessageBlockId::new(), severity, text: TextBlock::new(text), dedup_key: None }
    }

    #[must_use]
    pub fn from_complete(severity: SystemSeverity, text: &str) -> Self {
        Self::new(severity, text.to_owned())
    }

    #[must_use]
    pub fn with_dedup_key(mut self, dedup_key: NoticeDedupKey) -> Self {
        self.dedup_key = Some(dedup_key);
        self
    }

    pub fn replace_text(&mut self, text: &str) {
        self.id = MessageBlockId::new();
        self.text = TextBlock::from_complete(text);
    }

    #[must_use]
    pub fn trailing_blank_lines(&self) -> usize {
        self.text.trailing_blank_lines()
    }
}

/// Ordered content block - text and tool calls interleaved as they arrive.
pub enum MessageBlock {
    Text(TextBlock),
    BtwExchange(BtwExchangeBlock),
    Notice(NoticeBlock),
    ToolCall(Box<ToolCallInfo>),
    /// Immutable result of an independently running tool, linked by tool ID.
    ToolResult {
        id: MessageBlockId,
        tool: Box<ToolCallInfo>,
    },
    Welcome(WelcomeBlock),
    /// Indicates N images were attached to this user message.
    ImageAttachment(ImageAttachmentBlock),
    /// Turn-level user dialog (e.g. `refusal_fallback_prompt`) rendered inline as
    /// a selectable chooser. Not anchored to a tool call.
    UserDialog(UserDialogBlock),
}

impl MessageBlock {
    pub(crate) fn cache(&self) -> &BlockCache {
        match self {
            Self::Text(block) => &block.cache,
            Self::BtwExchange(block) => &block.cache,
            Self::Notice(block) => &block.text.cache,
            Self::ToolCall(tool) | Self::ToolResult { tool, .. } => &tool.cache,
            Self::Welcome(block) => &block.cache,
            Self::ImageAttachment(block) => &block.cache,
            Self::UserDialog(block) => &block.cache,
        }
    }
}

/// Presentation-only side-question exchange. It is never reconstructed as main conversation
/// history and uses one immutable render cache for the complete bordered card.
pub struct BtwExchangeBlock {
    pub id: MessageBlockId,
    pub question: String,
    pub answer: String,
    pub cache: BlockCache,
}

impl BtwExchangeBlock {
    #[must_use]
    pub fn new(question: String, answer: String) -> Self {
        Self { id: MessageBlockId::new(), question, answer, cache: BlockCache::default() }
    }
}

/// Inline chooser for a turn-level `request_user_dialog`. Carries the oneshot
/// responder back to the bridge; `response_tx` is taken once the user answers.
pub struct UserDialogBlock {
    pub id: MessageBlockId,
    pub request_id: String,
    pub payload: model::RefusalFallbackPayload,
    pub options: Vec<model::UserDialogOption>,
    pub selected_index: usize,
    /// Whether this dialog currently has keyboard focus (shows the selection
    /// arrow and accepts navigation/confirm input).
    pub focused: bool,
    /// The resolved choice or cancellation; None means the dialog is pending.
    pub outcome: Option<model::RequestUserDialogOutcome>,
    pub response_tx: Option<tokio::sync::oneshot::Sender<model::RequestUserDialogResponse>>,
    pub cache: BlockCache,
}

impl UserDialogBlock {
    #[must_use]
    pub fn new(
        request: model::RequestUserDialogRequest,
        response_tx: tokio::sync::oneshot::Sender<model::RequestUserDialogResponse>,
    ) -> Self {
        Self {
            id: MessageBlockId::new(),
            request_id: request.request_id,
            payload: request.payload,
            options: request.options,
            selected_index: 0,
            focused: false,
            outcome: None,
            response_tx: Some(response_tx),
            cache: BlockCache::default(),
        }
    }

    pub fn resolve(&mut self, outcome: model::RequestUserDialogOutcome) {
        self.outcome = Some(outcome);
        self.focused = false;
        self.cache.invalidate();
    }
}

/// Lightweight block for image attachment indicators. Carries a [`BlockCache`]
/// to satisfy the render-budget invariant that every [`MessageBlock`] variant
/// has a cache, even though the cached content is trivially small.
pub struct ImageAttachmentBlock {
    pub id: MessageBlockId,
    pub count: usize,
    pub cache: BlockCache,
}

impl ImageAttachmentBlock {
    #[must_use]
    pub fn new(count: usize) -> Self {
        Self { id: MessageBlockId::new(), count, cache: BlockCache::default() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageRole {
    User,
    Assistant,
    System(Option<SystemSeverity>),
    Welcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemSeverity {
    Info,
    Warning,
    Error,
}

pub struct WelcomeBlock {
    pub id: MessageBlockId,
    pub version: String,
    /// The account's plan, or its login method when it has none; `None`
    /// until the status snapshot arrives.
    pub subscription: Option<String>,
    pub cwd: String,
    /// `None` until the session connects.
    pub session_id: Option<String>,
    pub tip_seed: u64,
    pub cache: BlockCache,
}
