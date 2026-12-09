// SPDX-License-Identifier: Apache-2.0

// Bridge peer for the end-to-end benchmark. Completes the handshake, then answers each prompt by
// replaying the next reply of a scenario file at a fixed rate. Runs under Bun or Node.
//
// CLAUDE_RS_PERF_SCENARIO  path to the scenario JSON written by perf/src/scenarios.rs:
//   { connect_delay_ms, history: [update...], replies: [{ interval_ms, chunk_bytes, items: [{ text } | { update }] }] }
// CLAUDE_RS_PERF_BRIDGE_LOG  optional NDJSON log of { name, unix_us } for prompt, first and last event.
//
// Pacing is by rate, not per event timer: every tick sends the events owed since the reply
// started, so coarse OS timers do not slow the stream down. interval_ms 0 sends everything at once.

import fs from 'node:fs';
import readline from 'node:readline';

const scenario = process.env.CLAUDE_RS_PERF_SCENARIO
  ? JSON.parse(fs.readFileSync(process.env.CLAUDE_RS_PERF_SCENARIO, 'utf8'))
  : { connect_delay_ms: 0, history: [], replies: [] };
const LOG = process.env.CLAUDE_RS_PERF_BRIDGE_LOG;
const SESSION = 'perf-session';
let replyIndex = 0;
let active = null;
const queued = [];

const unixMicros = () => Math.round((performance.timeOrigin + performance.now()) * 1000);
const log = name => {
  if (LOG) fs.appendFileSync(LOG, `${JSON.stringify({ name, unix_us: unixMicros() })}\n`);
};
const send = event => process.stdout.write(`${JSON.stringify(event)}\n`);
const update = update => send({ event: 'session_update', session_id: SESSION, update });

const model = {
  requested_id: null,
  resolved_id: 'perf-model',
  display_name_short: 'Perf',
  display_name_long: 'Perf replay model',
  catalog_id: null,
  supports_effort: false,
  supported_effort_levels: [],
  supports_fast_mode: null,
  supports_auto_mode: null,
  supports_adaptive_thinking: null,
  is_authoritative: true,
};

// Expands a reply into the updates it sends, splitting text into chunk_bytes pieces.
function expand(reply) {
  const size = Math.max(1, reply.chunk_bytes ?? 24);
  const updates = [];
  for (const item of reply.items) {
    if (item.update) {
      updates.push(item.update);
      continue;
    }
    for (let at = 0; at < item.text.length; at += size) {
      updates.push({ type: 'agent_message_chunk', content: { type: 'text', text: item.text.slice(at, at + size) } });
    }
  }
  return updates;
}

function startReply(messageUuid) {
  send({ event: 'user_message_started', session_id: SESSION, message_uuid: messageUuid, source: 'command_lifecycle' });
  const reply = scenario.replies.length ? scenario.replies[replyIndex++ % scenario.replies.length] : { items: [] };
  const updates = expand(reply);
  const interval = reply.interval_ms ?? 2;
  const started = performance.now();
  let sent = 0;
  log('reply_started');
  const finish = () => {
    clearInterval(active?.timer);
    active = null;
    send({ event: 'turn_complete', session_id: SESSION, terminal_reason: 'completed', queued_turn_count: queued.length });
    log('reply_finished');
    if (queued.length) startReply(queued.shift());
  };
  const tick = () => {
    const owed = interval > 0 ? Math.min(updates.length, Math.floor((performance.now() - started) / interval) + 1) : updates.length;
    while (sent < owed) update(updates[sent++]);
    if (sent >= updates.length) finish();
  };
  active = { timer: null };
  if (interval > 0 && updates.length) active.timer = setInterval(tick, 1);
  else tick();
}

function connect(message) {
  send({
    event: 'connected',
    session_id: SESSION,
    cwd: message.cwd,
    current_model: model,
    available_models: [],
    mode: null,
    fast_mode_state: 'off',
    fast_mode_disabled_reason: null,
    history_updates: scenario.history?.length ? scenario.history : null,
    restored_input: null,
  });
  log('connected');
}

readline
  .createInterface({ input: process.stdin })
  .on('line', raw => {
    let message;
    try {
      message = JSON.parse(raw);
    } catch {
      return;
    }
    switch (message.command) {
      case 'initialize':
        send({
          event: 'initialized',
          result: {
            agent_name: 'perf-replay',
            agent_version: '0.0.0',
            auth_methods: [],
            capabilities: {
              prompt_image: false,
              prompt_embedded_context: false,
              supports_session_listing: false,
              supports_resume_session: false,
            },
          },
        });
        break;
      case 'create_session':
      case 'new_session':
      case 'resume_session':
        setTimeout(() => connect(message), scenario.connect_delay_ms ?? 0);
        break;
      case 'prompt':
        log('prompt');
        if (active) {
          queued.push(message.message_uuid);
          send({ event: 'user_message_queued', session_id: SESSION, message_uuid: message.message_uuid });
        } else startReply(message.message_uuid);
        break;
      case 'get_status_snapshot':
        // An API-key account, which reports no plan: the welcome must still settle on it.
        send({ event: 'status_snapshot', session_id: SESSION, account: { api_key_source: 'user' }, request_id: message.request_id });
        break;
      case 'cancel_turn':
        send({ event: 'turn_interrupt_receipt', session_id: SESSION, still_queued: queued.slice(), request_id: message.request_id });
        break;
      case 'shutdown':
        process.exit(0);
    }
  })
  .on('close', () => process.exit(0));
