import {
  getSessionMessages,
  type SDKSessionInfo,
  renameSession,
} from "@anthropic-ai/claude-agent-sdk";
import type { BridgeCommand } from "../types.js";
import { sessionPluginFolders } from "./plugin_inventory.js";
import {
  findProjectSession,
  emitSessionResumeFailed,
  emitSessionsList,
  failConnection,
  listSessionsJoiningInFlight,
  setSessionListingDir,
  slashError,
  writeEvent,
  emitSystemNoticeUpdate,
} from "./events.js";
import { getSessionTranscriptMessages, mapSessionMessagesToUpdates } from "./history.js";
import { isSessionOpenElsewhere } from "./open_elsewhere.js";
import { bridgeLogger, LOG_TARGETS } from "./logger.js";
import {
  awaitSessionInitialization,
  closeAllSessions,
  closeSessionWithLogging,
  commitDeferredSession,
  setInteractiveApprovals,
  createSession,
  detachSessionForClose,
  sessions,
  type SessionState,
} from "./session_lifecycle.js";
import { emitSessionTitle } from "./session_title.js";
import type { RewindConversationPlan } from "../bridge.js";

type LifecycleCommand = Extract<
  BridgeCommand,
  {
    command:
      | "list_sessions"
      | "initialize"
      | "create_session"
      | "resume_session"
      | "resume_session_at"
      | "new_session"
      | "shutdown";
  }
>;

export async function handleLifecycleCommand(
  command: LifecycleCommand,
  requestId: string | undefined,
  sdkVersionError: string | undefined,
  deps: {
    buildRewindConversationPlan: (
      messages: import("@anthropic-ai/claude-agent-sdk").SessionMessage[],
      targetUserMessageId: string,
    ) => RewindConversationPlan | null;
  },
): Promise<void> {
  switch (command.command) {
    case "list_sessions":
      void emitSessionsList(requestId);
      return;
    case "initialize":
      await initialize(command, requestId, sdkVersionError);
      return;
    case "create_session":
      await create(command, requestId);
      return;
    case "resume_session":
      if (!requestId) {
        slashError(command.session_id, "resume requires an operation id");
        return;
      }
      await resumeMatched(command, requestId, undefined);
      return;
    case "resume_session_at":
      await resumeAt(command, requestId, deps.buildRewindConversationPlan);
      return;
    case "new_session":
      await replace(command, requestId);
      return;
    case "shutdown":
      await shutdown(requestId);
  }
}

async function connectCandidate(
  options: Parameters<typeof createSession>[0],
  sourceId?: string,
): Promise<SessionState> {
  const candidate = await createSession({ ...options, deferConnect: true });
  candidate.resumeSourceId = sourceId;
  try {
    await awaitSessionInitialization(candidate);
    commitDeferredSession(candidate);
    return candidate;
  } catch (error) {
    detachSessionForClose(candidate);
    await closeSessionWithLogging(candidate, {
      reason: "candidate_rejected",
      requestId: options.requestId,
    });
    throw error;
  }
}

async function resumeAt(
  command: Extract<LifecycleCommand, { command: "resume_session_at" }>,
  requestId: string | undefined,
  buildPlan: (
    messages: import("@anthropic-ai/claude-agent-sdk").SessionMessage[],
    targetUserMessageId: string,
  ) => RewindConversationPlan | null,
): Promise<void> {
  if (!requestId) {
    slashError(command.session_id, "resume before a selected message requires an operation id");
    return;
  }
  const targetUserMessageId = command.target_user_message_id.trim();
  if (!targetUserMessageId) {
    emitSessionResumeFailed(command.session_id, requestId, "resume target cannot be empty");
    return;
  }

  try {
    const matched = await findProjectSession(command.session_id);
    if (!matched) {
      emitSessionResumeFailed(
        command.session_id,
        requestId,
        `unknown session: ${command.session_id}`,
      );
      return;
    }
    const cwd = matched.cwd ?? process.cwd();
    const historyMessages = await getSessionMessages(command.session_id, {
      dir: cwd,
      includeSystemMessages: true,
    });
    const plan = buildPlan(historyMessages, targetUserMessageId);
    if (!plan) {
      throw new Error(`stale or inconsistent resume target: ${targetUserMessageId}`);
    }

    const staleSessions = Array.from(sessions.values());
    const previous = sessions.get(command.session_id);
    const pluginPaths = previous ? sessionPluginFolders(previous) : [];
    const connectEvent = staleSessions.length > 0 ? "session_replaced" : "connected";
    await connectCandidate(
      {
        cwd,
        pluginPaths,
        launchSettings: command.launch_settings,
        connectEvent,
        requestId,
        sessionsToCloseAfterConnect: staleSessions,
        ...(plan.resumeSessionAtUuid
          ? {
              resume: command.session_id,
              resumeSessionAt: plan.resumeSessionAtUuid,
              resumeDropsTurn: plan.resumeDropsTurnId,
              forkSession: true,
              resumeUpdates: plan.resumeUpdates,
            }
          : {}),
      },
      command.session_id,
    );
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    const userMessage = message.startsWith("Resume rejected by --resume-drops-turn:")
      ? "The session changed while you were selecting a message, so Claude Code refused to discard the newer turn. Reopen Resume and try again."
      : `Failed to fork before selected message: ${message}`;
    emitSessionResumeFailed(command.session_id, requestId, userMessage);
  }
}

/**
 * The app starts the bridge in the bridge's own directory, before the user trusts the project,
 * so the runtime reads no project configuration at startup. `initialize` arrives only after
 * trust; from then on the bridge works in the project, as relative paths and fallbacks expect.
 */
function enterProjectDirectory(cwd: string, requestId: string | undefined): void {
  try {
    process.chdir(cwd);
  } catch (error) {
    bridgeLogger.warn({
      target: LOG_TARGETS.BRIDGE_LIFECYCLE,
      eventName: "bridge_project_directory_unavailable",
      message: "bridge could not enter the project directory",
      outcome: "failure",
      ...(requestId ? { requestId } : {}),
      fields: { error_message: error instanceof Error ? error.message : String(error) },
    });
  }
}

async function initialize(
  command: Extract<LifecycleCommand, { command: "initialize" }>,
  requestId: string | undefined,
  sdkVersionError: string | undefined,
): Promise<void> {
  if (sdkVersionError) {
    bridgeLogger.error({
      target: LOG_TARGETS.BRIDGE_LIFECYCLE,
      eventName: "bridge_initialize_failed",
      message: "bridge initialization failed due to unsupported SDK version",
      outcome: "failure",
      ...(requestId ? { requestId } : {}),
      fields: { error_message: sdkVersionError },
    });
    failConnection(sdkVersionError, requestId);
    return;
  }
  setInteractiveApprovals(command.metadata?.interactive_approvals === true);
  enterProjectDirectory(command.cwd, requestId);
  setSessionListingDir(command.cwd);
  writeEvent(
    {
      event: "initialized",
      result: {
        agent_name: "claude-rs-agent-bridge",
        agent_version: "0.1.0",
        auth_methods: [
          {
            id: "claude-login",
            name: "Log in with Claude",
            description: "Run `claude /login` in a terminal",
          },
        ],
        capabilities: {
          prompt_image: true,
          prompt_embedded_context: true,
          supports_session_listing: true,
          supports_resume_session: true,
        },
      },
    },
    requestId,
  );
  // The listing answers this request, but session startup must not wait for it: the lifecycle
  // lane is serial, so awaiting here would hold the following create or resume command until the
  // history scan finished. The list options are captured before the first await.
  void emitSessionsList(requestId).catch(() => {
    // emitSessionsList reports its own failures.
  });
}

async function create(
  command: Extract<LifecycleCommand, { command: "create_session" }>,
  requestId: string | undefined,
): Promise<void> {
  bridgeLogger.info({
    target: LOG_TARGETS.APP_SESSION,
    eventName: "session_create_requested",
    message: "session creation requested",
    outcome: "start",
    ...(requestId ? { requestId } : {}),
    fields: {
      cwd: command.cwd,
      resume_requested: command.resume !== undefined,
    },
  });
  setSessionListingDir(command.cwd);
  if (command.continue_session) {
    if (command.resume) {
      throw new Error("continue_session cannot be combined with resume");
    }
    const recent = [...(await listSessionsJoiningInFlight())].sort(
      (a, b) => b.lastModified - a.lastModified,
    )[0];
    if (recent) {
      // The listing that picked the session already carries its record and cwd; resuming from it
      // directly avoids listing the project a second time.
      await resumeMatched(
        {
          command: "resume_session",
          session_id: recent.sessionId,
          launch_settings: command.launch_settings,
        },
        requestId,
        recent,
      );
      return;
    }
  }
  await createSession({
    cwd: command.cwd,
    resume: command.resume,
    ...(command.resume && command.launch_settings.fork_session ? { forkSession: true } : {}),
    launchSettings: command.launch_settings,
    connectEvent: "connected",
    requestId,
  });
}

async function resumeMatched(
  command: Extract<LifecycleCommand, { command: "resume_session" }>,
  requestId: string | undefined,
  known: SDKSessionInfo | undefined,
): Promise<void> {
  bridgeLogger.info({
    target: LOG_TARGETS.APP_SESSION,
    eventName: "session_resume_requested",
    message: "session resume requested",
    outcome: "start",
    ...(requestId ? { requestId } : {}),
    sessionId: command.session_id,
  });
  try {
    const matched = known ?? (await findProjectSession(command.session_id));
    if (!matched) {
      bridgeLogger.warn({
        target: LOG_TARGETS.APP_SESSION,
        eventName: "session_resume_lookup_failed",
        message: "session resume requested for an unknown session",
        outcome: "failure",
        ...(requestId ? { requestId } : {}),
        sessionId: command.session_id,
        fields: { reason: "unknown_session" },
      });
      throw new Error(`unknown session: ${command.session_id}`);
    }
    const historyMessages = await getSessionTranscriptMessages(
      command.session_id,
      matched.cwd ? { dir: matched.cwd } : {},
    );
    const resumeUpdates = mapSessionMessagesToUpdates(historyMessages);
    const staleSessions = Array.from(sessions.values());
    const hadActiveSession = staleSessions.length > 0;
    bridgeLogger.info({
      target: LOG_TARGETS.APP_SESSION,
      eventName: "session_resume_history_loaded",
      message: "session resume history loaded",
      outcome: "success",
      ...(requestId ? { requestId } : {}),
      sessionId: command.session_id,
      fields: {
        history_message_count: historyMessages.length,
        history_update_count: resumeUpdates.length,
        stale_session_count: staleSessions.length,
      },
    });
    // Looked up before connecting: this session registers itself once its process starts. A fork
    // writes to a new transcript, so the original being open does not matter.
    const openElsewhere =
      !command.launch_settings.fork_session && (await isSessionOpenElsewhere(command.session_id));
    const session = await connectCandidate(
      {
        cwd: matched.cwd ?? process.cwd(),
        resume: command.session_id,
        ...(command.launch_settings.fork_session ? { forkSession: true } : {}),
        launchSettings: command.launch_settings,
        ...(resumeUpdates.length > 0 ? { resumeUpdates } : {}),
        connectEvent: hadActiveSession ? "session_replaced" : "connected",
        requestId,
        ...(hadActiveSession ? { sessionsToCloseAfterConnect: staleSessions } : {}),
      },
      known ? undefined : command.session_id,
    );
    if (openElsewhere) {
      emitSystemNoticeUpdate(
        session,
        "warning",
        "This session appears to be open in another Claude Code window. Messages sent from both can get mixed up in the saved conversation. Close the other window or fork this session to keep them apart.",
      );
    }
    await renameResumedSession(command, matched.cwd, requestId, session);
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    bridgeLogger.error({
      target: LOG_TARGETS.APP_SESSION,
      eventName: "session_resume_failed",
      message: "session resume failed",
      outcome: "failure",
      ...(requestId ? { requestId } : {}),
      sessionId: command.session_id,
      fields: { error_message: message },
    });
    if (known || !requestId) failConnection(`failed to continue session: ${message}`, requestId);
    else
      emitSessionResumeFailed(
        command.session_id,
        requestId,
        `failed to resume session: ${message}`,
      );
  }
}

/**
 * Apply a launch name to the session being resumed and report the new title. A fork is a new
 * conversation and takes the SDK `title` option instead (buildLaunchQueryOptions), leaving the
 * original's title alone.
 *
 * The rename waits for initialization to succeed: the SDK validates MCP servers and settings
 * while the session starts, so a resume that fails there leaves the saved title untouched, and
 * the startup tasks have already reported why. A signed-out user initializes successfully, but
 * the startup tasks then ask for sign-in and the app starts a new session after /login, so the
 * resumed one is not renamed either. Otherwise the connect event has been sent, so a rename
 * failure, an SDK or disk failure since the app validated the flags, is reported on the
 * connected session like any other error. It does not end the resume: the conversation matters
 * more than its label.
 */
async function renameResumedSession(
  command: Extract<LifecycleCommand, { command: "resume_session" }>,
  cwd: string | undefined,
  requestId: string | undefined,
  session: SessionState,
): Promise<void> {
  const name = command.launch_settings.name;
  if (name === undefined || command.launch_settings.fork_session) {
    return;
  }
  if (session.authHintSent) {
    return;
  }
  try {
    await renameSession(command.session_id, name, cwd ? { dir: cwd } : undefined);
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    bridgeLogger.warn({
      target: LOG_TARGETS.APP_SESSION,
      eventName: "session_launch_rename_failed",
      message: "failed to apply the launch name to the resumed session",
      outcome: "failure",
      ...(requestId ? { requestId } : {}),
      sessionId: command.session_id,
      fields: { error_message: message },
    });
    slashError(session.sessionId, `failed to rename session: ${message}`, requestId);
    return;
  }
  await emitSessionTitle(session);
}

async function replace(
  command: Extract<LifecycleCommand, { command: "new_session" }>,
  requestId: string | undefined,
): Promise<void> {
  bridgeLogger.info({
    target: LOG_TARGETS.APP_SESSION,
    eventName: "session_new_requested",
    message: "replacement session requested",
    outcome: "start",
    ...(requestId ? { requestId } : {}),
    fields: { cwd: command.cwd },
  });
  // A user-requested switch has a chat to return to. Login and logout
  // intentionally retire the previous identity before opening a new one.
  if (command.previous_session_id) {
    const previous = sessions.get(command.previous_session_id);
    if (!previous) {
      slashError(command.previous_session_id, "The previous session is unavailable.", requestId);
      return;
    }
    try {
      await connectCandidate({
        cwd: command.cwd,
        launchSettings: command.launch_settings,
        connectEvent: "session_replaced",
        requestId,
        sessionsToCloseAfterConnect: Array.from(sessions.values()),
      });
    } catch (error) {
      slashError(
        previous.sessionId,
        `Failed to start a new session: ${error instanceof Error ? error.message : String(error)}`,
        requestId,
      );
    }
    return;
  }
  await closeAllSessions({ reason: "new_session_requested", requestId });
  setSessionListingDir(command.cwd);
  await createSession({
    cwd: command.cwd,
    launchSettings: command.launch_settings,
    connectEvent: "session_replaced",
    requestId,
  });
}

async function shutdown(requestId: string | undefined): Promise<void> {
  bridgeLogger.info({
    target: LOG_TARGETS.BRIDGE_LIFECYCLE,
    eventName: "bridge_shutdown_requested",
    message: "bridge shutdown requested",
    outcome: "start",
    ...(requestId ? { requestId } : {}),
  });
  await closeAllSessions({ reason: "bridge_shutdown_requested", requestId });
  bridgeLogger.info({
    target: LOG_TARGETS.BRIDGE_LIFECYCLE,
    eventName: "bridge_shutdown_completed",
    message: "bridge shutdown completed",
    outcome: "success",
    ...(requestId ? { requestId } : {}),
  });
  process.exit(0);
}
