import { getSessionInfo } from "@anthropic-ai/claude-agent-sdk";
import { emitSessionUpdate, emitSystemNoticeUpdate } from "./events.js";
import { bridgeLogger, LOG_TARGETS } from "./logger.js";
import type { SessionState } from "./session_lifecycle.js";

/**
 * Send the session's title as the public session API reports it, so the app
 * never keeps a title of its own making. The app stores it idempotently, so
 * every read that returns a title sends it.
 *
 * Measured on Claude Code 2.1.288 (bundled with the pinned SDK): a launch-time
 * `-n` name and a /rename reach `getSessionInfo` only after a turn, so the
 * title is read again after every top-level turn and every rename the app
 * requests. After /clear the new session id already reports the old title.
 * `customTitle` falls back to the generated title after the first turn.
 */
export async function emitSessionTitle(
  session: SessionState,
  options?: { afterWrite: boolean },
): Promise<void> {
  const sessionId = session.sessionId;
  const read = (session.titleReads ?? 0) + 1;
  session.titleReads = read;
  // A later read, a replacement or a close supersedes both the title and any warning.
  const current = () =>
    !session.closing && session.sessionId === sessionId && session.titleReads === read;
  let title: string | null;
  try {
    const info = await getSessionInfo(sessionId, { dir: session.cwd });
    if (!info) return;
    title = info.customTitle ?? null;
  } catch (error) {
    bridgeLogger.warn({
      target: LOG_TARGETS.APP_SESSION,
      eventName: "session_title_read_failed",
      message: "failed to read the session title",
      outcome: "failure",
      sessionId,
      fields: { error_message: error instanceof Error ? error.message : String(error) },
    });
    if (options?.afterWrite && current()) {
      emitSystemNoticeUpdate(
        session,
        "warning",
        "Session title saved, but the displayed title could not be refreshed.",
      );
    }
    return;
  }
  if (!current()) {
    return;
  }
  emitSessionUpdate(sessionId, { type: "session_title_update", title });
}
