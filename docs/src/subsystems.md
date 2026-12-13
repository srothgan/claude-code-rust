# Subsystem ownership and invariants

The [architecture overview](architecture.md) follows one prompt through the application. These entry points cover the boundaries where replay, SDK state or asynchronous delivery affect what the user sees.

The internal NDJSON contract joins Rust wire definitions in `src/agent/wire/` with `agent-sdk/src/types.ts`. Change both sides and their producers, consumers and tests together. The runtime executes the compiled `agent-sdk/dist/bridge.js`, so rebuild after editing TypeScript.

## Startup and launch settings

Session launch options have different lifetimes across a resume or a new conversation. [Startup tests](https://github.com/srothgan/claude-code-rust/blob/main/tests/cli_startup.rs) [Bridge launch configuration](https://github.com/srothgan/claude-code-rust/blob/main/agent-sdk/src/bridge/launch_config.test.ts)

The [session picker](conversations.md#resuming-sessions) replaces its inventory only after a successful listing. The bridge discards a late listing once a newer result has reached the app. A failed listing leaves the launch prompt pending. The 50-session limit applies to the recent list. Exact resume and fork lookups use the same project and worktree scope without that limit.

Rust accepts a resume result only when the request ID and requested source match the pending operation. A fork can return a different session ID. The bridge keeps the active query available while the candidate initializes, even when both use the same ID. It publishes the candidate and releases buffered updates only after initialization and any required fork validation succeed. A rejected candidate closes without replacing the active chat. [Bridge lifecycle](https://github.com/srothgan/claude-code-rust/blob/main/agent-sdk/src/bridge/session_lifecycle.ts) [Session events](https://github.com/srothgan/claude-code-rust/blob/main/src/app/events/session.rs)

## Rewind and fork targets

The bridge lists eligible user prompts newest first. It checks every message ID once and rejects the whole list if any ID is missing, blank or duplicated after trimming. The first eligible prompt starts a fresh conversation. Later targets retain the immediately preceding record, which may be a tool receipt, a system message or another prompt. The previous assistant ID is separate from this anchor.

When the user selects a target, the bridge reloads the history, checks the selection again and builds only the retained portion for replay. A fork before the latest eligible prompt also supplies that prompt’s ID to the SDK so it can reject a concurrent change. [Rewind planning](https://github.com/srothgan/claude-code-rust/blob/main/agent-sdk/src/bridge.ts) [Transcript classification tests](https://github.com/srothgan/claude-code-rust/blob/main/agent-sdk/src/bridge/transcript_presentation.test.ts)

## Inline approvals and answers

The bridge resolves the grants offered for each permission request once. The option description and the SDK response use the same rules and destinations. With no suggestions, “Always allow” covers every use of that tool in `localSettings`. When automatic review is unavailable, the bridge offers approval for one call or denial.

Permission choices and the selected grant's scope appear in the tool card. If you scroll away, return to the card before pressing Enter. Questions and model switches show the selected answer beside the composer. Enter confirms only the current request and answer after the terminal has displayed them. Keys captured before that frame cannot approve it. A changed answer, replacement, lost focus, resize or failed write requires a fresh presentation. If the details cannot fit, enlarge the terminal or use Escape to decline. An idle question can skip an empty answer, but a selection or note must have been shown before submission.

## MCP elicitation ownership

A URL callback can settle while another request is waiting for input. Session and request identity determine which draft survives. [Queue and settlement tests](https://github.com/srothgan/claude-code-rust/blob/main/src/app/config/mcp/elicitation/tests/audit.rs)

The Rust elicitation queue owns answers, validation and pending-send state; the Config overlay presents the active entry. Transport admission does not settle a callback. Settlement removes only its matching request; session teardown clears the queue without opening the next queued URL. Preserve answers on a transport failure so the user can retry.

## Source highlighting

A collapsed preview can hide the line that opened a multiline string. The highlighter carries the parser state through hidden text. [Source highlighter](https://github.com/srothgan/claude-code-rust/blob/main/src/ui/highlight.rs)

## Settings and trust

The bridge resolves the saved settings cascade and checks policy. Rust selects the app profile at launch and passes the same absolute path to Config, the footer and the updater. Update checks, skip choices and installation outcomes change only the fields they own in the latest locked document. A check that finds no newer release clears obsolete skips and install errors. [Settings persistence tests](https://github.com/srothgan/claude-code-rust/blob/main/agent-sdk/src/bridge/settings_service.test.ts) [Config workflow tests](https://github.com/srothgan/claude-code-rust/blob/main/tests/config_flow.rs)

Workspace trust uses a separate document. Acceptance holds its lock from the initial read through replacement. If another writer holds the lock or the file changes before the final check, acceptance fails and the user can retry. A symbolic link or another non-regular file cannot supply or receive workspace trust.

## Presentation and timing

Replayed timestamps come from the transcript. A local observation made while replaying would display the time the history was opened. [Transcript metadata tests](https://github.com/srothgan/claude-code-rust/blob/main/agent-sdk/src/bridge/transcript_presentation.test.ts) [Time and locale formatting](https://github.com/srothgan/claude-code-rust/blob/main/src/app/presentation.rs)

## Transcript rendering

The transcript survives changes in terminal width. Row layout and native scrollback depend on the current viewport. [Inline layout tests](https://github.com/srothgan/claude-code-rust/blob/main/src/ui/rows/inline_chat/layout_tests.rs)

## Streaming render cost

Keep frame cost independent of transcript length and the size of the block being streamed. The renderer reuses unchanged live rows and caches completed code lines. A fresh layout still walks the committed prefix to check which rows it can skip. Measure that traversal separately from layout and drawing. A cache must draw exactly the rows a full layout draws, and must fall back to a full layout when its input changes in a way it does not track. [Render benchmark](https://github.com/srothgan/claude-code-rust/blob/main/src/app/terminal_runtime/chat_session/render_bench.rs) [Markdown layout tests](https://github.com/srothgan/claude-code-rust/blob/main/src/ui/markdown/mod.rs) [Rendering performance](testing.md#rendering-performance)

## Resize replay

A resize can interrupt insertion into native scrollback. Replaying a second time must retain the history already visible to the reader.

A replay writes at most the scrollback limit of committed rows from the end of the transcript. When earlier rows are omitted, one notice marks the cut. A message larger than the limit loses its top rows. The cap bounds row layout and terminal output. The app still collects IDs for omitted messages and confirms them when replay finishes so those rows stay out of the live viewport. The streaming reply stays live. Launching into a saved session writes its history through the same capped replay, below the shell output already in scrollback, which it never clears. Reading mode and export are not limited. [Capped replay tests](https://github.com/srothgan/claude-code-rust/blob/main/src/app/terminal_runtime/chat_session/audit_tests.rs) [Terminal resize regressions](https://github.com/srothgan/claude-code-rust/blob/main/tests/terminal_resize.rs)

## Transcript reading

The terminal session owns the scrollback cap, insertion progress and confirmed history IDs. During replay, the reader uses the full retained layout to find its position. Entering or leaving reading mode preserves any replay already in progress. `Ctrl+L` redraws the mutable viewport without writing committed history again.

Reading position is anchored to retained content so the same passage can be found after reflow. [Replay workflow tests](https://github.com/srothgan/claude-code-rust/blob/main/tests/support/terminal_replay_audit.rs)

## `/copy`

Copying a response uses the underlying message text, including content beyond the visible viewport. [Response selection and clipboard handling](https://github.com/srothgan/claude-code-rust/blob/main/src/app/copy.rs)

## Drafts and pending prompts

The composer records attachment positions with their payloads. Typing a badge literally produces plain text. Undo and redo restore the text, cursor and attachments together. [Composer edits](https://github.com/srothgan/claude-code-rust/blob/main/src/app/input/mod.rs)

Launch prompts, idle submissions and follow-ups share a pending queue. A bridge acknowledgement keeps the draft recoverable. A matching start consumes the pending prefix once. If output arrives before the start, an existing reply keeps its output. With no active reply, the first pending prompt takes ownership. [Submission tests](https://github.com/srothgan/claude-code-rust/blob/main/src/app/input/submit.rs) [Draft recovery](conversations.md#recover-a-draft)

## Turn activity and thinking

An SDK idle observation can hide the activity indicator while a reply still owns output. The terminal result or session teardown releases that owner. An interrupt request carries its own ID and targets the current prompt UUID when available. The bridge can withdraw a scheduled or buffered prompt until it hands the message to the SDK. After handoff it requests an interrupt. A failed request permits retry. Only a terminal abort marks the turn interrupted. [Turn events](https://github.com/srothgan/claude-code-rust/blob/main/src/app/events/turn.rs) [Interrupt dispatch](https://github.com/srothgan/claude-code-rust/blob/main/agent-sdk/src/bridge/command_dispatch.ts)

The bridge observes SDK activity transitions. The footer can render those transitions without guessing from pauses in output. [Bridge activity projection](https://github.com/srothgan/claude-code-rust/blob/main/agent-sdk/src/bridge/activity.ts) [Rust activity state](https://github.com/srothgan/claude-code-rust/blob/main/src/app/session/activity.rs)

## Background tool execution

An inventory refresh may arrive after a newer run has started under the same task ID. Run identity determines which update can change that task. [Bridge task lifecycle](https://github.com/srothgan/claude-code-rust/blob/main/agent-sdk/src/bridge/tasks.ts)

The bridge's shared run-admission decision rejects older runs before updating task state. A newer run resets the previous outcome and keeps launch association tied to the invocation that established it. Unversioned observations cannot replace an identified run without matching invocation evidence. Inventory removal retains a session-scoped run tombstone so stale snapshots cannot resurrect an older execution.

## Subagents view

A saved subagent can outlive the live task that created it. The session owns discovery and transcript access. [Saved subagent tests](https://github.com/srothgan/claude-code-rust/blob/main/agent-sdk/src/bridge/saved_subagents.test.ts) [Rust subagent view state](https://github.com/srothgan/claude-code-rust/blob/main/src/app/session/subagent.rs)

Stop requests capture session, task, expected run and request identity. Immediately before calling the SDK, the bridge verifies the expected run still matches and the task is a running local agent. An acknowledgement confirms dispatch, not a stopped outcome; lifecycle events own the outcome. The SDK's `stopTask(task_id)` cannot atomically target a particular run after dispatch. [Stop dispatch](https://github.com/srothgan/claude-code-rust/blob/main/agent-sdk/src/bridge/subagents.ts)

## Session title

Status matches each rename or generated title to the session and request ID of its write. A failed rename leaves the draft in the open dialog. Title reads and recent-session listings refresh the displayed data independently, so a failed refresh cannot undo a successful write. [Status tests](https://github.com/srothgan/claude-code-rust/blob/main/src/app/config/status_usage_tests.rs)

Renaming appends to the SDK transcript. The Status row checks whether that session has a saved transcript before offering a rename. Project-directory resolution also supplies the memory-file row. [Project-path and transcript fixtures](https://github.com/srothgan/claude-code-rust/blob/main/src/env/claude_paths/audit_tests.rs) [SDK title tests](https://github.com/srothgan/claude-code-rust/blob/main/agent-sdk/src/bridge/session_title.test.ts)

## Notifications

Opening saved history should never send another desktop notification. Replay and live delivery share the same identity checks. [Delivery and replay tests](https://github.com/srothgan/claude-code-rust/blob/main/src/app/platform/notify/audit_tests.rs)

Replay seeds delivery identities without sending alerts. Suppressed live events are consumed rather than delayed until focus or settings change. Native SDK notices remain transcript-only. A proactive tool result permits local fallback only with an explicit negative local-delivery report and no SDK suppression other than `no_transport`; absent delivery metadata does not authorize another send. The local footer can appear before the bridge acknowledges settings for the current session and directory. Only events received after that acknowledgement can trigger alerts, and the relevant category must be available. A conversation reset keeps the same session’s preferences and pending requests. Session replacement invalidates both. [Notification owner](https://github.com/srothgan/claude-code-rust/blob/main/src/app/platform/notify/mod.rs)

## Session plugin attachments

A plugin reload may require confirmation. Only an applied result can change the session's confirmed attachments. [Plugin runtime tests](https://github.com/srothgan/claude-code-rust/blob/main/agent-sdk/src/bridge/plugin_runtime.test.ts) [Plugin inventory tests](https://github.com/srothgan/claude-code-rust/blob/main/agent-sdk/src/bridge/plugin_inventory.test.ts)

The SDK inventory is the evidence that an attachment loaded; launch intent alone cannot create a confirmed row. Confirmed attachment folders are carried through replacement of the same session, while a new session receives no inherited attachment paths. The bridge validates display metadata and projects attachments without fabricating persistent installation records. [Attachment inventory](https://github.com/srothgan/claude-code-rust/blob/main/agent-sdk/src/bridge/plugin_inventory.ts)
