import type { PermissionResult, PermissionUpdate } from "@anthropic-ai/claude-agent-sdk";
import type { PermissionOutcome, PermissionOption } from "../types.js";

// Only the updates attached to a displayed grant can be returned to the SDK.
export function permissionOffer(
  toolName: string,
  suggestions: PermissionUpdate[] | undefined,
  suppressAlwaysAllowRule: boolean,
  unchecked: boolean,
) {
  const options: PermissionOption[] = [];
  const grants = new Map<string, PermissionUpdate[]>();
  function grant(id: string, name: string, updates: PermissionUpdate[]) {
    grants.set(id, updates);
    options.push({ option_id: id, name, kind: id });
  }

  grant("allow_once", "Allow once", []);
  if (!unchecked) {
    const session: PermissionUpdate[] = [];
    const persistent: PermissionUpdate[] = [];
    for (const update of structuredClone(suggestions ?? [])) {
      if (["userSettings", "projectSettings", "localSettings"].includes(update.destination)) {
        persistent.push(update);
      } else {
        session.push(update);
      }
    }
    if (session.length) grant("allow_session", "Allow for session", session);
    if (!suppressAlwaysAllowRule && (persistent.length || !session.length)) {
      if (!persistent.length) {
        persistent.push({
          type: "addRules",
          rules: [{ toolName }],
          behavior: "allow",
          destination: "localSettings",
        });
      }
      grant("allow_always", "Always allow", persistent);
    }
  }
  options.push({ option_id: "reject_once", name: "Deny", kind: "reject_once" });

  function result(
    outcome: PermissionOutcome,
    toolUseID: string,
    updatedInput: Record<string, unknown>,
  ): PermissionResult {
    const updates = outcome.outcome === "selected" ? grants.get(outcome.option_id) : undefined;
    if (!updates) {
      return {
        behavior: "deny",
        message: outcome.outcome === "cancelled" ? "Permission cancelled" : "Permission denied",
        toolUseID,
      };
    }
    return {
      behavior: "allow",
      updatedInput,
      toolUseID,
      ...(updates.length ? { updatedPermissions: updates } : {}),
    };
  }
  return { options, result };
}
