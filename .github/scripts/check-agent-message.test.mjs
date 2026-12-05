import assert from "node:assert/strict";
import test from "node:test";
import { checkAgentMessage } from "./check-agent-message.mjs";

test("agent drafts use the project title, bullet body and attribution conventions", () => {
  const title = "fix(status): resolve SDK project paths";
  const bullets = ["- preserve Unicode path units", "- reject device-name overrides"];
  const draft = [title, "", ...bullets].join("\n");
  checkAgentMessage(draft);
  checkAgentMessage(draft.replaceAll("\n", "\r\n"));
  for (const invalid of [
    draft.replace("fix(", "unknown("),
    draft.replace("(status)", ""),
    [title, "", bullets[0]].join("\n"),
    [title, "", ...bullets, ...bullets, ...bullets].join("\n"),
    draft + "\n\nCo-Authored-By: Automation",
    draft + "\n\nGenerated with an assistant",
  ]) {
    assert.throws(() => checkAgentMessage(invalid));
  }
});
