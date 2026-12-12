import type { SessionState } from "./session_lifecycle.js";
import type { BridgeCommand } from "../types.js";
import { writeEvent } from "./events.js";
import { bridgeLogger, LOG_TARGETS } from "./logger.js";

type CancelTurnCommand = Extract<BridgeCommand, { command: "cancel_turn" }>;

export type InterruptibleSession = {
  query: {
    interrupt: () => Promise<{ still_queued?: string[] } | undefined>;
  };
};

type CancelTurnDispatchDeps = {
  requestId?: string;
  sessionById: (sessionId: string) => InterruptibleSession | null | undefined;
  slashError: (sessionId: string, message: string, requestId?: string) => void;
};

export async function dispatchCancelTurnCommand(
  command: CancelTurnCommand,
  deps: CancelTurnDispatchDeps,
): Promise<void> {
  const session = deps.sessionById(command.session_id);
  if (!session) {
    deps.slashError(command.session_id, `unknown session: ${command.session_id}`, deps.requestId);
    return;
  }
  let receipt: Awaited<ReturnType<InterruptibleSession["query"]["interrupt"]>>;
  try {
    receipt = await session.query.interrupt();
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    deps.slashError(command.session_id, `failed to interrupt turn: ${message}`, deps.requestId);
    return;
  }
  const stillQueued = Array.isArray(receipt?.still_queued)
    ? receipt.still_queued.filter((entry): entry is string => typeof entry === "string")
    : [];
  writeEvent(
    {
      event: "turn_interrupt_receipt",
      session_id: command.session_id,
      still_queued: stillQueued,
    },
    deps.requestId,
  );
  if (stillQueued.length > 0) {
    bridgeLogger.info({
      target: LOG_TARGETS.APP_SESSION,
      eventName: "interrupt_receipt_still_queued",
      message: "interrupt receipt reported queued async messages",
      outcome: "success",
      sessionId: command.session_id,
      ...(deps.requestId ? { requestId: deps.requestId } : {}),
      fields: {
        still_queued_count: stillQueued.length,
        still_queued: stillQueued,
      },
    });
  }
}

// The SDK exposes this interrupt variant at runtime only. The UUID guards
// against interrupting a turn after the queued batch has already started.
export function queuedSender(session: SessionState) {
  if (!session.sdkCapabilities?.has("interrupt_send_now_v1")) return undefined;
  const query = session.query as { sendQueuedNow?: (uuid: string) => Promise<unknown> };
  return typeof query.sendQueuedNow === "function" ? query.sendQueuedNow.bind(query) : undefined;
}

export async function dispatchSendQueuedNow(
  command: Extract<BridgeCommand, { command: "send_queued_now" }>,
  session: SessionState | undefined | null,
  requestId?: string,
): Promise<void> {
  const { session_id, message_uuid } = command;
  const send =
    session?.sessionId === session_id && requestId && message_uuid.trim()
      ? queuedSender(session)
      : undefined;
  const event = { event: "queued_send_status" as const, session_id, message_uuid };
  if (!send) {
    writeEvent({ ...event, status: "unavailable" }, requestId);
    return;
  }
  let receipt: unknown;
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    receipt = await Promise.race([
      send(message_uuid),
      new Promise<undefined>((resolve) => {
        timer = setTimeout(() => resolve(undefined), 10000);
      }),
    ]);
  } catch {
    // The native interrupt may already have taken effect. Never retry it here.
    receipt = undefined;
  } finally {
    clearTimeout(timer);
  }
  const status =
    receipt === "stopped" || receipt === "delivering" || receipt === "nothing_waiting"
      ? receipt
      : "unknown";
  writeEvent({ ...event, status }, requestId);
}
