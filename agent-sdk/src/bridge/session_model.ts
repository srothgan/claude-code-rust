import { readAppliedSettings, type AppliedSettingsRead } from "./query_settings.js";
import {
  emitCurrentModelUpdate,
  refreshCurrentModel,
  type SessionState,
} from "./session_lifecycle.js";
import { SessionObservations } from "./session_observations.js";

const observations = new SessionObservations();
// Context summaries can report the runtime model as a side effect. A reset
// retires that read without invalidating a session-scoped settings refresh.
const contextModels = new SessionObservations();

export function beginContextModelRead(session: SessionState): () => boolean {
  return contextModels.begin(session);
}

export function invalidateContextModelRead(session: SessionState): void {
  contextModels.begin(session);
}

export function observeSessionModel(session: SessionState, model: string): void {
  beginSessionModelRead(session);
  session.resolvedRuntimeModelId = model;
}

export function beginSessionModelRead(session: SessionState): () => boolean {
  invalidateContextModelRead(session);
  return observations.begin(session);
}

/** Publish the runtime model, including policy step-downs, rather than the requested alias. */
export async function refreshSessionModel(
  session: SessionState,
  emit = true,
  read?: AppliedSettingsRead,
): Promise<void> {
  const sessionId = session.sessionId;
  const current = read?.current ?? beginSessionModelRead(session);
  let model: string | undefined;
  let failure: unknown;
  try {
    const applied = await (read?.applied ?? readAppliedSettings(session.query));
    if (typeof applied.model !== "string" || applied.model.length === 0)
      throw new Error("No applied model was reported.");
    model = applied.model;
  } catch (error) {
    failure = error;
  }
  if (!current()) {
    if (emit && !session.closing && session.sessionId === sessionId)
      emitCurrentModelUpdate(session);
    return;
  }
  session.resolvedRuntimeModelId = model;
  refreshCurrentModel(session);
  if (emit) emitCurrentModelUpdate(session);
  if (failure)
    throw new Error("The current model could not be verified. Retry /model.", { cause: failure });
}
