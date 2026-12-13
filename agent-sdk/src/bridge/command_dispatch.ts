import type { SessionState } from "./session_lifecycle.js";
import type { BridgeCommand } from "../types.js";
import { writeEvent } from "./events.js";

type CancelTurnCommand = Extract<BridgeCommand, { command: "cancel_turn" }>;

type CancelTurnDispatchDeps = {
  requestId?: string;
  sessionById: (sessionId: string) => SessionState | null | undefined;
};

export async function dispatchCancelTurnCommand(
  command: CancelTurnCommand,
  deps: CancelTurnDispatchDeps,
): Promise<void> {
  const { session_id, message_uuid } = command;
  const event = { event: "turn_interrupt_receipt" as const, session_id };
  const session = deps.sessionById(session_id);
  if (!session) {
    writeEvent({ ...event, error: `unknown session: ${session_id}` }, deps.requestId);
    return;
  }
  if (message_uuid) {
    if (session.input.withdraw((message) => message.uuid === message_uuid)) {
      writeEvent({ ...event, withdrawn: message_uuid }, deps.requestId);
      return;
    }
    if (session.deliveredPrompts?.[0]?.uuid !== message_uuid) {
      writeEvent({ ...event, error: "The targeted prompt is no longer active." }, deps.requestId);
      return;
    }
  }
  try {
    const receipt = await session.query.interrupt();
    const queued = receipt?.still_queued;
    writeEvent(
      {
        ...event,
        ...(Array.isArray(queued)
          ? { still_queued: queued.filter((entry): entry is string => typeof entry === "string") }
          : {}),
      },
      deps.requestId,
    );
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    writeEvent({ ...event, error: `failed to interrupt turn: ${message}` }, deps.requestId);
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
