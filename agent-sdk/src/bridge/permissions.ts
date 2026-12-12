import type {
  PermissionResult,
  PermissionRuleValue,
  PermissionUpdate,
} from "@anthropic-ai/claude-agent-sdk";
import type { PermissionOutcome, PermissionOption } from "../types.js";

function formatPermissionRule(rule: PermissionRuleValue): string {
  return rule.ruleContent === undefined
    ? `${rule.toolName} (all uses)`
    : `${rule.toolName}(${rule.ruleContent})`;
}

function describeUpdate(update: PermissionUpdate): string {
  const scope = `${update.destination} · ${update.type}`;
  if (
    update.type === "addRules" ||
    update.type === "replaceRules" ||
    update.type === "removeRules"
  ) {
    return `${scope} ${update.behavior} · ${update.rules.map(formatPermissionRule).join(", ")}`;
  }
  if (update.type === "setMode") return `${scope} · ${update.mode}`;
  return `${scope} · ${update.directories.join(", ")}`;
}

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
    options.push({
      option_id: id,
      name,
      kind: id,
      ...(updates.length ? { description: updates.map(describeUpdate).join("\n") } : {}),
    });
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
