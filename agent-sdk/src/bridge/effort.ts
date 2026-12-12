import { EFFORT_LEVELS, type EffortLevel } from "../types.js";
import { emitEffortRestriction, emitSessionUpdate } from "./events.js";
import { bridgeLogger, LOG_TARGETS } from "./logger.js";
import { appliedSettings, readQuerySettings } from "./query_settings.js";
import { asRecordOrNull } from "./shared.js";
import type { SessionState } from "./session_lifecycle.js";
import { SessionObservations } from "./session_observations.js";

export function isEffortLevel(value: unknown): value is EffortLevel {
  return typeof value === "string" && EFFORT_LEVELS.some((level) => level === value);
}

function resolvedEffort(value: unknown): EffortLevel | null {
  if (value === null || isEffortLevel(value)) return value;
  throw new Error("The Agent SDK did not report a valid applied effort level.");
}

export function emitEffortConfigOptionUpdate(sessionId: string, effort: EffortLevel | null): void {
  emitSessionUpdate(sessionId, {
    type: "config_option_update",
    option_id: "effortLevel",
    value: effort,
  });
}

// Observations may arrive while a control read is in flight. A later init message wins.
const observations = new SessionObservations();

export function observeSessionEffort(session: SessionState, value: unknown): void {
  if (value !== null && !isEffortLevel(value)) return;
  observations.begin(session);
  emitEffortConfigOptionUpdate(session.sessionId, value);
}

// Init may supersede the applied level without reporting anything about policy.
const policyObservations = new SessionObservations();

function observePolicy(session: SessionState, settings: Record<string, unknown>): void {
  if (!Array.isArray(settings.sources)) return;
  const policy = settings.sources
    .map(asRecordOrNull)
    .find((row) => row?.source === "policySettings");
  const level = asRecordOrNull(policy?.settings)?.lockedEffortLevel;
  const locked = isEffortLevel(level) && level !== "max";
  if (locked === !!session.effortLocked) return;
  session.effortLocked = locked;
  emitEffortRestriction(session);
}

export async function checkEffortPolicy(session: SessionState): Promise<void> {
  const current = policyObservations.begin(session);
  const settings = await readQuerySettings(session.query);
  if (!current()) throw new Error("Session settings changed. Try again.");
  observePolicy(session, settings);
  if (session.effortLocked) throw new Error("Your organization controls session effort.");
}

export function beginSessionEffortRead(
  session: SessionState,
  settings = readQuerySettings(session.query),
) {
  return {
    settings,
    current: observations.begin(session),
    policyCurrent: policyObservations.begin(session),
  };
}

export async function refreshSessionEffort(
  session: SessionState,
  read = beginSessionEffortRead(session),
): Promise<boolean> {
  const sessionId = session.sessionId;
  const { current, policyCurrent } = read;
  let verified = false;
  let effort: EffortLevel | null = null;
  try {
    const settings = await read.settings;
    if (policyCurrent()) observePolicy(session, settings);
    effort = resolvedEffort(appliedSettings(settings).effort);
    verified = true;
  } catch (error) {
    bridgeLogger.warn({
      target: LOG_TARGETS.APP_SESSION,
      eventName: "effort_verification_failed",
      message: "Applied effort could not be verified",
      outcome: "failure",
      sessionId,
      fields: { error_message: error instanceof Error ? error.message : String(error) },
    });
  }
  if (current()) {
    emitEffortConfigOptionUpdate(sessionId, effort);
    return verified;
  }
  return true;
}
