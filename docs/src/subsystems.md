# Subsystem ownership and invariants

The [architecture overview](architecture.md) follows one prompt through the application. These entry points cover the boundaries where replay, SDK state or asynchronous delivery affect what the user sees.

## Startup and launch settings

Session launch options have different lifetimes across a resume or a new conversation. [Startup tests](https://github.com/srothgan/claude-code-rust/blob/main/tests/cli_startup.rs) [Bridge launch configuration](https://github.com/srothgan/claude-code-rust/blob/main/agent-sdk/src/bridge/launch_config.test.ts)

## MCP elicitation ownership

A URL callback can settle while another request is waiting for input. Session and request identity determine which draft survives. [Queue and settlement tests](https://github.com/srothgan/claude-code-rust/blob/main/src/app/config/mcp/elicitation/tests/audit.rs)

## Source highlighting

A collapsed preview can hide the line that opened a multiline string. The highlighter carries the parser state through hidden text. [Source highlighter](https://github.com/srothgan/claude-code-rust/blob/main/src/ui/highlight.rs)

## Settings and trust

The saved settings cascade, the effective permissions of the running session and workspace trust have distinct owners. Concurrent saves must preserve unrelated edits. [Settings persistence tests](https://github.com/srothgan/claude-code-rust/blob/main/agent-sdk/src/bridge/settings_service.test.ts) [Config workflow tests](https://github.com/srothgan/claude-code-rust/blob/main/tests/config_flow.rs)

## Presentation and timing

Replayed timestamps come from the transcript. A local observation made while replaying would display the time the history was opened. [Transcript metadata tests](https://github.com/srothgan/claude-code-rust/blob/main/agent-sdk/src/bridge/transcript_presentation.test.ts) [Time and locale formatting](https://github.com/srothgan/claude-code-rust/blob/main/src/app/presentation.rs)

## Transcript rendering

The transcript survives changes in terminal width. Row layout and native scrollback depend on the current viewport. [Inline layout tests](https://github.com/srothgan/claude-code-rust/blob/main/src/ui/inline_chat_rows/layout_tests.rs)

## Streaming render cost

A frame's cost must not grow with the transcript or with the block being streamed. Work that would grow, such as laying out committed history or re-rendering the completed lines of a code block, is skipped or cached. A cache must draw exactly the rows a full layout draws, and must fall back to a full layout when its input changes in a way it does not track. [Render benchmark](https://github.com/srothgan/claude-code-rust/blob/main/src/app/terminal_runtime/chat_session/render_bench.rs) [Markdown layout tests](https://github.com/srothgan/claude-code-rust/blob/main/src/ui/markdown/mod.rs) [Rendering performance](testing.md#rendering-performance)

## Resize replay

A resize can interrupt insertion into native scrollback. Replaying a second time must retain the history already visible to the reader. [Terminal resize regressions](https://github.com/srothgan/claude-code-rust/blob/main/tests/terminal_resize.rs)

## Transcript reading

Reading position is anchored to retained content so the same passage can be found after reflow. [Replay workflow tests](https://github.com/srothgan/claude-code-rust/blob/main/tests/support/terminal_replay_audit.rs)

## `/copy`

Copying a response uses the underlying message text, including content beyond the visible viewport. [Response selection and clipboard handling](https://github.com/srothgan/claude-code-rust/blob/main/src/app/copy.rs)

## Turn activity and thinking

The bridge observes SDK activity transitions. The footer can render those transitions without guessing from pauses in output. [Bridge activity projection](https://github.com/srothgan/claude-code-rust/blob/main/agent-sdk/src/bridge/activity.ts) [Rust activity state](https://github.com/srothgan/claude-code-rust/blob/main/src/app/session/activity.rs)

## Background tool execution

An inventory refresh may arrive after a newer run has started under the same task ID. Run identity determines which update can change that task. [Bridge task lifecycle](https://github.com/srothgan/claude-code-rust/blob/main/agent-sdk/src/bridge/tasks.ts)

## Subagents view

A saved subagent can outlive the live task that created it. The session owns discovery and transcript access. [Saved subagent tests](https://github.com/srothgan/claude-code-rust/blob/main/agent-sdk/src/bridge/saved_subagents.test.ts) [Rust subagent view state](https://github.com/srothgan/claude-code-rust/blob/main/src/app/session/subagent.rs)

## Session title

Renaming appends to the SDK transcript. The Status row checks whether that session has a saved transcript before offering a rename. Project-directory resolution also supplies the memory-file row. [Project-path and transcript fixtures](https://github.com/srothgan/claude-code-rust/blob/main/src/env/claude_paths/audit_tests.rs) [SDK title tests](https://github.com/srothgan/claude-code-rust/blob/main/agent-sdk/src/bridge/session_title.test.ts)

## Notifications

Opening saved history should never send another desktop notification. Replay and live delivery share the same identity checks. [Delivery and replay tests](https://github.com/srothgan/claude-code-rust/blob/main/src/app/platform/notify/audit_tests.rs)

## Session plugin attachments

A plugin reload may require confirmation. Only an applied result can change the session's confirmed attachments. [Plugin runtime tests](https://github.com/srothgan/claude-code-rust/blob/main/agent-sdk/src/bridge/plugin_runtime.test.ts) [Plugin inventory tests](https://github.com/srothgan/claude-code-rust/blob/main/agent-sdk/src/bridge/plugin_inventory.test.ts)
