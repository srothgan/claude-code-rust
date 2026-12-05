import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

// The PR action already owns the allowed types as a YAML literal block.
const workflow = readFileSync(new URL("../workflows/pr-title.yml", import.meta.url), "utf8");
const block = workflow.match(/^([ \t]*)types: \|\r?\n((?:\1[ \t]+[a-z]+\r?\n)+)/m);
if (!block) throw new Error("Cannot read the allowed types from pr-title.yml");
const types = new Set(block[2].trim().split(/\s+/));

export function checkAgentMessage(message) {
  const [title, separator, ...body] = message.trimEnd().split(/\r?\n/);
  const heading = /^([a-z]+)\([^()\s]+\): \S/.exec(title);
  if (!heading || !types.has(heading[1])) throw new Error("Expected an allowed type(scope) and a subject");
  if (separator !== "") throw new Error("Separate the subject and body with a blank line");
  const bullets = body.filter((line) => /^- \S/.test(line));
  if (bullets.length < 2 || bullets.length > 5) throw new Error("Expected two to five body bullets");
  if (body.some((line) => /^(?:co-authored-by:|generated-by:|(?:🤖\s*)?generated (?:by|with)\s)/i.test(line))) {
    throw new Error("Remove the attribution trailer");
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  checkAgentMessage(readFileSync(process.argv[2] ?? 0, "utf8"));
}
