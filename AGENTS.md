# Repository instructions

## Working style and scope

- Be precise, concise and evidence-based. Inspect the relevant code, configuration, tests and existing patterns before changing behavior.
- A request to review, investigate, compare or discuss authorizes inspection and recommendations. Wait for an implementation instruction before editing.
- Proceed with clear, scoped implementation requests. Discuss materially different designs before editing, and ask only when ambiguity affects behavior, scope, data or consequential side effects.
- Challenge assumptions and explain counterarguments. Ground agreement in evidence and verify version-specific behavior against authoritative sources.
- Keep changes focused on the requested work and preserve unrelated local changes.

## Change discipline and architecture

- Follow the actual entry point through downstream behavior, including relevant failure, retry, replay and persistence paths. Complete all affected parts of the requested workflow.
- Give each invariant, transition and derived value one authoritative owner. Avoid mirrored state, duplicated semantic rules and parallel implementations.
- Fix root causes rather than adding guards or fallbacks around an unresolved ownership or workflow defect. Add defensive checks at real boundaries.
- Remove superseded code, state, helpers and tests within the changed scope. Preserve important behavioral guarantees and move their regression coverage to the new owner.
- Do not hide unused production code behind `#[cfg(test)]`. Remove obsolete code; if temporarily retained, use `#[allow(dead_code)]` with a removal note.

## Repository structure and validation

- Read [Development](docs/src/development.md), [Architecture](docs/src/architecture.md) and the relevant [subsystem guarantees](docs/src/subsystems.md) for the affected area. Follow [Testing](docs/src/testing.md) for current commands and required checks, including performance comparisons for hot paths.
- Rust bridge transport, wire definitions and model conversion live under `src/agent/`; session and application behavior live under `src/app/`; terminal rendering lives under `src/ui/`. The TypeScript SDK integration lives under `agent-sdk/src/`.
- Keep Rust wire definitions in `src/agent/wire/` and TypeScript definitions in `agent-sdk/src/types.ts` consistent when changing the protocol. Update producers, consumers and relevant tests together.
- Use npm from the repository root with its single workspace lockfile. Bun is the bundled bridge runtime. Rebuild the bridge after TypeScript changes; source runs execute `agent-sdk/dist/bridge.js`.
- SDK pins and Rust license headers are checked by `.github/scripts/check-source-contracts.mjs`; Rust lint policy lives in `Cargo.toml` and `clippy.toml`. Use `thiserror` for library errors and `anyhow` in main/app code.
- Edit generators rather than generated bridge, book, package or archive output. Follow [Packaging](docs/src/packaging.md) for artifact ownership.
- Test observable behavior at the relevant boundary, using independent expected results. Cover reachable failure and negative guarantees; avoid tests that only mirror implementation details or freeze incidental prose and counts.
- For rendering, verify the relevant rows, association, selection and clipping. Synchronize asynchronous tests on correlated events or persisted outcomes rather than arbitrary sleeps or cosmetic messages.
- Start with focused checks, then run the relevant broader validation. Report what actually ran, failures and skipped checks; never imply an unexecuted check passed.
- Review the complete diff before finishing for missing requirements, stale behavior, duplicated authority, inconsistent contracts, generated follow-up and unrelated changes.

## Git and commit messages

Git operations are allowed within the requested task, including inspection, staging and ordinary branch operations. Commit or push when requested; do not make a commit merely because implementation finished. Obtain explicit authorization for destructive operations or history rewrites, and preserve unrelated work.

Before committing, review the complete staged diff. Use `git mv` when appropriate for tracked moves or renames.

When writing or suggesting a commit message:

- Describe the final change against its parent commit, its purpose and resulting behavior. Use imperative mood, present tense and concrete language.
- Use `<type>(<scope>): <subject>` with a type allowed by `.github/workflows/pr-title.yml`, followed by a blank line and 2–5 precise body bullets.
- Avoid vague subjects, implementation diaries, abandoned approaches and temporary planning files unless those files are part of the intended change.
- Never add agent, model, provider or tool attribution anywhere in the message: no `Co-Authored-By`, generated-by footer, model credit or promotional text.

## Approval and process boundaries

Read-only inspection of GitHub issues, pull requests and repository settings is allowed. Creating or changing GitHub issues, pull requests or repository settings, creating or changing tags, triggering releases, publishing artifacts and changing release workflows require explicit user approval.

Stop only processes started for this task and never terminate `claude-rs-bridge-bun.exe`.

Edit the changelog only with explicit authorization. Preserve historical entries.
