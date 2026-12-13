import type { BridgeCommand } from "../types.js";
import { emitMcpOperationError, slashError, writeEvent } from "./events.js";
import {
  handleMcpAuthenticateCommand,
  handleMcpClearAuthCommand,
  handleMcpOauthCallbackUrlCommand,
  handleMcpReconnectCommand,
  handleMcpSetServersCommand,
  handleMcpStatusCommand,
  handleMcpToggleCommand,
} from "./mcp.js";
import { sessionById } from "./session_lifecycle.js";

type McpCommand = Extract<
  BridgeCommand,
  {
    command:
      | "mcp_status"
      | "mcp_reconnect"
      | "mcp_toggle"
      | "mcp_set_servers"
      | "mcp_authenticate"
      | "mcp_clear_auth"
      | "mcp_oauth_callback_url";
  }
>;

export async function handleMcpCommand(command: McpCommand, requestId?: string): Promise<void> {
  const session = sessionById(command.session_id);
  if (!session) {
    const message = `unknown session: ${command.session_id}`;
    if (command.command === "mcp_status") {
      writeEvent(
        {
          event: "mcp_snapshot",
          session_id: command.session_id,
          source: "mcp_status",
          servers: [],
          auth_capabilities: {
            authenticate: false,
            clear_auth: false,
            submit_oauth_callback_url: false,
          },
          error: message,
        },
        requestId,
      );
    } else if (command.command === "mcp_set_servers") {
      emitMcpOperationError(command.session_id, { operation: "set-servers", message }, requestId);
    } else {
      slashError(command.session_id, message, requestId);
    }
    return;
  }
  switch (command.command) {
    case "mcp_status":
      await handleMcpStatusCommand(session, requestId);
      return;
    case "mcp_reconnect":
      await handleMcpReconnectCommand(session, command, requestId);
      return;
    case "mcp_toggle":
      await handleMcpToggleCommand(session, command, requestId);
      return;
    case "mcp_set_servers":
      await handleMcpSetServersCommand(session, command, requestId);
      return;
    case "mcp_authenticate":
      await handleMcpAuthenticateCommand(session, command, requestId);
      return;
    case "mcp_clear_auth":
      await handleMcpClearAuthCommand(session, command, requestId);
      return;
    case "mcp_oauth_callback_url":
      await handleMcpOauthCallbackUrlCommand(session, command, requestId);
  }
}
