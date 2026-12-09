// SPDX-License-Identifier: Apache-2.0

use super::prelude::*;

impl App {
    /// Ensure the synthetic welcome message exists at index 0.
    pub fn ensure_welcome_message(&mut self) {
        if self
            .transcript
            .messages()
            .first()
            .is_some_and(|m| matches!(m.role, MessageRole::Welcome))
        {
            return;
        }
        self.insert_message_tracked(0, self.build_welcome_message());
    }

    /// The account's plan, or its login method when the account has no plan
    /// (API keys, external providers). `None` only while the status snapshot
    /// is outstanding, so an account without a plan still resolves.
    #[must_use]
    fn welcome_subscription_display(&self) -> Option<String> {
        let account = self.session_runtime.account_info.as_ref()?;
        let plan = account.subscription_type.as_deref().map(str::trim).filter(|v| !v.is_empty());
        Some(plan.map_or_else(|| account.login_method_label(), str::to_owned))
    }

    #[must_use]
    fn welcome_cwd_display(&self) -> &str {
        let cwd = self.cwd.trim();
        if cwd.is_empty() { "-" } else { cwd }
    }

    #[must_use]
    fn welcome_session_id_display(&self) -> Option<String> {
        self.session_runtime
            .session_id
            .as_ref()
            .map(|value| value.to_string().trim().to_owned())
            .filter(|value| !value.is_empty())
    }

    #[must_use]
    pub(crate) fn build_welcome_message(&self) -> ChatMessage {
        let subscription = self.welcome_subscription_display();
        let session_id = self.welcome_session_id_display();
        ChatMessage::welcome(
            env!("CARGO_PKG_VERSION"),
            subscription.as_deref(),
            self.welcome_cwd_display(),
            session_id.as_deref(),
        )
    }

    #[must_use]
    pub(crate) fn current_welcome_tip_seed(&self) -> Option<u64> {
        let first = self.transcript.messages().first()?;
        let MessageBlock::Welcome(welcome) = first.blocks.first()? else {
            return None;
        };
        Some(welcome.tip_seed)
    }

    pub(crate) fn apply_welcome_tip_seed(message: &mut ChatMessage, tip_seed: u64) {
        let Some(MessageBlock::Welcome(welcome)) = message.blocks.first_mut() else {
            return;
        };
        welcome.tip_seed = tip_seed;
    }

    /// Update the welcome message with the latest session/account snapshot.
    pub fn sync_welcome_snapshot(&mut self) {
        let version = env!("CARGO_PKG_VERSION");
        let subscription = self.welcome_subscription_display();
        let cwd = self.welcome_cwd_display().to_owned();
        let session_id = self.welcome_session_id_display();
        let Some(first) = self.transcript.messages().first() else {
            return;
        };
        if !matches!(first.role, MessageRole::Welcome) {
            return;
        }
        let mut changed = false;
        {
            let Some(first) = self.transcript.messages_mut().first_mut() else {
                return;
            };
            let Some(MessageBlock::Welcome(welcome)) = first.blocks.first_mut() else {
                return;
            };
            if welcome.version != version
                || welcome.subscription != subscription
                || welcome.cwd != cwd
                || welcome.session_id != session_id
            {
                version.clone_into(&mut welcome.version);
                welcome.subscription = subscription;
                welcome.cwd = cwd;
                welcome.session_id = session_id;
                welcome.cache.invalidate();
                changed = true;
            }
        }
        if changed {
            self.recompute_message_retained_bytes(0);
            self.request_chat_repaint();
        }
    }
}
