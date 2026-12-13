# Architecture

Claude Code Rust is a terminal application with two local components: a Rust process owns the interface and application state; a TypeScript bridge translates between the app and Anthropic's Agent SDK. Read [Development](development.md) to run a checkout and [Testing](testing.md) to validate a change.

## Runtime Shape

```text
Keyboard / terminal events
           |
           v
Rust app state and event loop <----> Rust terminal rendering
           |
     NDJSON commands / events
           |
           v
TypeScript bridge <----> Claude Agent SDK <----> Claude services and tools
```

<a id="rust-terminal-app"></a><a id="agent-sdk-bridge"></a>

Rust starts a Tokio runtime and runs the app inside a `LocalSet`, which supports the non-`Send` parts of terminal and child-process handling. The bridge is a child process running under Bun. Newline-delimited JSON (NDJSON) carries one command or event envelope per line over its standard input and output.

Support commands such as `doctor`, CLI help, completions and manual generation take a separate path before an interactive session starts. Detailed launch resolution belongs in [Startup and launch settings](subsystems.md#startup-and-launch-settings).

## Follow one prompt

1. Startup resolves the working directory and launch arguments. The app handles trust, authentication and session selection before admitting an initial prompt.
2. Rust saves a snapshot of the draft under a new message UUID. It expands attached pastes and sends images in document order before the text. The pending preview stays outside permanent scrollback.
3. The bridge checks the prompt?s conversation ID against the latest SDK reset and acknowledges admission to the SDK input queue. Rust commits only the UUIDs the SDK identifies as started. Several starts can share one assistant reply. Output without a prompt ID can still be displayed while unnamed drafts remain recoverable. The SDK supplies model output, tool activity and interaction requests.
4. The bridge converts those results into typed events. Rust applies them to the relevant session state; permission and question requests become interactive UI.
5. Rendering projects the canonical transcript into terminal rows. Finished output enters terminal scrollback; the live reply, composer and footer remain in the active area.
6. A permission answer or other interaction travels back through the command path. Completion, cancellation and failure are handled by their lifecycle owners, rather than inferred from displayed text.

## State ownership

Rust derives the composer's availability from connection and error state, the active command, and turn execution. A command owns its request ID and any data needed to finish it. Activity, compaction and cancellation can coexist with a command. Completing the command leaves those facts intact. [Session and conversation lifetimes](subsystems.md#conversation-and-session-changes) describe which operations survive a transition.

## Streaming and drawing

A streamed reply reaches the screen in small text deltas, so this path runs many times per second and its cost decides how the app keeps up.

1. The bridge writes each SDK event as one NDJSON line. Diagnostic records, including their sizes and failure classifications, are built only when their log level is enabled.
2. A Rust reader task parses each line, converts it into model types and sends it to the main loop over a channel.
3. The main loop applies ready events in rounds, up to 64 rounds between frames, so a burst of deltas leads to one frame, not one frame per delta.
4. A frame lays out only the live part of the transcript. Committed history is already in the terminal's scrollback and is skipped, and a streaming code block reuses the rows of its completed lines, so the cost of a frame does not grow with the transcript or with the block being streamed.
5. The frame is drawn inside a synchronized update and written to stdout in one write when the update ends. The terminal size is read only where a draw needs it.

The [render benchmark](testing.md#rendering-performance) measures steps 2 to 4. The rules each cache must follow are in [Streaming render cost](subsystems.md#streaming-render-cost).

## Where a change belongs

| Change | Start here | Relevant coverage |
| --- | --- | --- |
| Launch flag or startup behavior | `src/lib.rs`, launch resolution, bridge session lifecycle | `tests/cli_startup.rs`, `tests/docs_cli_contract.rs` |
| Saved setting or structured editor | Bridge settings catalog/service; Rust config state and UI | Bridge settings tests, `tests/config_flow.rs` |
| Slash command or composer interaction | App command and input handling, bridge dispatch where needed | `tests/slash_input_flow.rs`, bridge command tests |
| Transcript layout, resizing or shutdown | UI layout and application terminal lifecycle | `tests/terminal_resize.rs` and rendering unit tests |
| SDK event or wire change | Bridge event projection and Rust conversion/consumer | Bridge contract tests plus the affected Rust workflow |
| Installer or package contents | `scripts/`, npm launcher and platform mapping | The `npm-package-layout` CI job; [Packaging](packaging.md) |

<a id="subsystems"></a>

The [testing guide](testing.md) covers local validation. [Subsystem ownership and invariants](subsystems.md) points to the implementation and regression coverage for individual features.

## Boundaries

Claude Code Rust owns the terminal UI, local settings surface, bridge process management and event rendering. Anthropic owns the SDK, authentication and service behavior, billing, models and upstream Claude Code semantics.

The application uses its local TypeScript bridge as the SDK integration point. SDK package subpath exports such as `/browser`, `/bridge` and `/assistant` are not the application's runtime entry point.

## Related maintainer guides

- [Packaging and release invariants](packaging.md): artifact layout, generation and verification.
- [Governance](governance.md): repository protection and publication authority.
- [Test and validate changes](testing.md): checks for each affected area.
