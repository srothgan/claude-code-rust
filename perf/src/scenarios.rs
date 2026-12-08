// SPDX-License-Identifier: Apache-2.0

//! Deterministic content for the replay bridge (`perf/bridge/replay-bridge.mjs`). Everything is
//! generated, so no recorded fixtures have to be maintained and the same input runs everywhere.

use serde_json::{Value, json};

/// Bytes per streamed text event and the pace between events, as a model typically streams.
pub const CHUNK_BYTES: usize = 24;
pub const INTERVAL_MS: u64 = 2;

/// Small deterministic generator, so content is identical across runs and machines.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 =
            self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[(self.next() % items.len() as u64) as usize]
    }
}

const WORDS: &[&str] = &[
    "render", "terminal", "frame", "buffer", "stream", "session", "history", "width", "layout",
    "cursor", "the", "a", "of", "and", "to", "in", "is", "that", "with", "for", "markdown",
    "parser", "update", "event", "bridge", "scroll", "resize", "measure", "line", "wrap", "cache",
    "glyph",
];

pub fn prose(bytes: usize, seed: u64) -> String {
    let mut rng = Rng(seed);
    let mut out = String::new();
    let mut paragraph = 0;
    while out.len() < bytes {
        paragraph += 1;
        if paragraph % 7 == 0 {
            out.push_str(&format!("## Section {paragraph}\n\n"));
        }
        if paragraph % 5 == 0 {
            for _ in 0..4 {
                out.push_str(&format!(
                    "- {} `{}` {}\n",
                    rng.pick(WORDS),
                    rng.pick(WORDS),
                    rng.pick(WORDS)
                ));
            }
            out.push('\n');
            continue;
        }
        let words = 40 + rng.next() % 50;
        for index in 0..words {
            let word = rng.pick(WORDS);
            match rng.next() % 23 {
                0 => out.push_str(&format!("**{word}**")),
                1 => out.push_str(&format!("`{word}`")),
                _ => out.push_str(word),
            }
            out.push(if index + 1 == words { '.' } else { ' ' });
        }
        out.push_str("\n\n");
    }
    out
}

pub fn code_block(bytes: usize, seed: u64) -> String {
    let mut rng = Rng(seed);
    let mut out = String::from("Here is the code:\n\n```rust\n");
    let mut function = 0;
    while out.len() < bytes {
        function += 1;
        out.push_str(&format!(
            "fn {}_{function}(input: &[u8]) -> Option<usize> {{\n",
            rng.pick(WORDS)
        ));
        for line in 0..(3 + rng.next() % 6) {
            out.push_str(&format!(
                "    let {}_{line} = input.iter().filter(|b| **b == b'{}').count(); // {}\n",
                rng.pick(WORDS),
                (b'a' + (rng.next() % 26) as u8) as char,
                rng.pick(WORDS),
            ));
        }
        out.push_str("    Some(input.len())\n}\n\n");
    }
    out.push_str("```\n");
    out
}

pub fn table(rows: usize, seed: u64) -> String {
    let mut rng = Rng(seed);
    let mut out = String::from("| # | Name | Kind | Size | Note |\n|---:|---|---|---:|---|\n");
    for row in 0..rows {
        out.push_str(&format!(
            "| {row} | {} | {} | {} | {} {} |\n",
            rng.pick(WORDS),
            rng.pick(WORDS),
            rng.next() % 100_000,
            rng.pick(WORDS),
            rng.pick(WORDS),
        ));
    }
    out
}

fn text_update(kind: &str, text: &str, uuid: &str) -> Value {
    json!({ "type": kind, "content": { "type": "text", "text": text }, "source_message_uuid": uuid })
}

/// Completed turns for the `connected` event: a user line and an answer with some Markdown.
pub fn history(turns: usize) -> Vec<Value> {
    let mut updates = Vec::with_capacity(turns * 2);
    for turn in 0..turns {
        updates.push(text_update(
            "user_message_chunk",
            &format!("Question {turn}: explain the {} path", WORDS[turn % WORDS.len()]),
            &format!("user-{turn}"),
        ));
        let mut answer = prose(500, turn as u64);
        if turn % 4 == 0 {
            answer.push_str(&code_block(300, turn as u64));
        }
        updates.push(text_update("agent_message_chunk", &answer, &format!("answer-{turn}")));
    }
    updates
}

/// Tool calls, each started, completed with output, then followed by a short line of text.
pub fn tool_storm(count: usize) -> Vec<Value> {
    let mut items = Vec::with_capacity(count * 3);
    for index in 0..count {
        let id = format!("tool-{index}");
        let command = format!("rg --count {} src/", WORDS[index % WORDS.len()]);
        items.push(json!({ "update": { "type": "tool_call", "tool_call": {
            "tool_call_id": id, "title": command, "kind": "execute", "status": "in_progress",
            "content": [], "raw_input": { "command": command }, "locations": [],
            "meta": { "claudeCode": { "toolName": "Bash" } } } } }));
        items.push(json!({ "update": { "type": "tool_call_update", "tool_call_update": {
            "tool_call_id": id, "fields": { "status": "completed",
            "raw_output": format!("src/app/mod.rs:{index}\nsrc/lib.rs:{}\n", index * 3) } } } }));
        items.push(json!({ "text": format!("Checked {}. ", WORDS[index % WORDS.len()]) }));
    }
    items
}

/// A bridge scenario file: optional history, replies to successive prompts, connect delay.
pub struct Script {
    pub connect_delay_ms: u64,
    pub history: Vec<Value>,
    pub replies: Vec<Reply>,
}

pub struct Reply {
    pub items: Vec<Value>,
    pub interval_ms: u64,
}

impl Reply {
    pub fn text(text: String) -> Self {
        Self { items: vec![json!({ "text": text })], interval_ms: INTERVAL_MS }
    }

    pub fn unpaced(mut self) -> Self {
        self.interval_ms = 0;
        self
    }
}

impl Script {
    pub fn new() -> Self {
        Self { connect_delay_ms: 0, history: Vec::new(), replies: Vec::new() }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "connect_delay_ms": self.connect_delay_ms,
            "history": self.history,
            "replies": self.replies.iter().map(|reply| json!({
                "interval_ms": reply.interval_ms,
                "chunk_bytes": CHUNK_BYTES,
                "items": reply.items,
            })).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generators_are_deterministic_and_sized() {
        assert_eq!(prose(2000, 1), prose(2000, 1));
        assert!(prose(2000, 1).len() >= 2000);
        assert!(code_block(5000, 2).ends_with("```\n"));
        assert_eq!(table(10, 3).lines().count(), 12);
        assert_eq!(history(3).len(), 6);
        assert_eq!(tool_storm(4).len(), 12);
    }
}
