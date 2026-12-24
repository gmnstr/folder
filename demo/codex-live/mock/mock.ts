// mock — a Responses-API upstream that streams a short assistant message per turn.
//
// Shapes follow <workdir>/codex/codex-rs/core/tests/common/responses.rs on the test container.
// Nothing here is model logic: turn ordinal N answers "ack <N>" (or a function
// call on MOCK_TOOL_TURN) so the transcript is auditable at a glance.

import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const PORT = Number(process.env.MOCK_PORT ?? "18002");
const RECORDS = process.env.MOCK_RECORDS ?? "/tmp/acp-live/mock-requests";
const TOOL_TURN = Number(process.env.MOCK_TOOL_TURN ?? "0");
const TOOL_NAME = process.env.MOCK_TOOL_NAME ?? "exec_command";
const TOOL_ARGS = process.env.MOCK_TOOL_ARGS ?? JSON.stringify({ cmd: "echo mock-tool-ok" });

mkdirSync(RECORDS, { recursive: true });

const WORDS = ["one", "two", "three", "four", "five", "six", "seven", "eight"];

let ordinal = 0;

function sse(eventType: string, data: unknown): string {
  return `event: ${eventType}\ndata: ${JSON.stringify(data)}\n\n`;
}

function buildStream(n: number): string {
  const id = `resp_${n}`;
  const itemId = `msg_${n}`;
  const callId = `call_${n}`;
  const text = `ack ${WORDS[(n - 1) % WORDS.length]}`;
  const tool = TOOL_TURN > 0 && n === TOOL_TURN;

  const frames: string[] = [];
  frames.push(sse("response.created", { type: "response.created", response: { id } }));

  if (tool) {
    frames.push(
      sse("response.output_item.added", {
        type: "response.output_item.added",
        output_index: 0,
        item: { type: "function_call", id: itemId, call_id: callId, name: TOOL_NAME, arguments: "" },
      }),
    );
    frames.push(
      sse("response.output_item.done", {
        type: "response.output_item.done",
        output_index: 0,
        item: { type: "function_call", id: itemId, call_id: callId, name: TOOL_NAME, arguments: TOOL_ARGS },
      }),
    );
  } else {
    frames.push(
      sse("response.output_item.added", {
        type: "response.output_item.added",
        output_index: 0,
        item: { type: "message", id: itemId, role: "assistant", status: "in_progress", content: [] },
      }),
    );
    frames.push(
      sse("response.content_part.added", {
        type: "response.content_part.added",
        item_id: itemId,
        output_index: 0,
        content_index: 0,
        part: { type: "output_text", text: "" },
      }),
    );
    frames.push(sse("response.output_text.delta", { type: "response.output_text.delta", item_id: itemId, output_index: 0, content_index: 0, delta: text }));
    frames.push(sse("response.output_text.done", { type: "response.output_text.done", item_id: itemId, output_index: 0, content_index: 0, text }));
    frames.push(
      sse("response.content_part.done", {
        type: "response.content_part.done",
        item_id: itemId,
        output_index: 0,
        content_index: 0,
        part: { type: "output_text", text },
      }),
    );
    frames.push(
      sse("response.output_item.done", {
        type: "response.output_item.done",
        output_index: 0,
        item: { type: "message", id: itemId, role: "assistant", status: "completed", content: [{ type: "output_text", text }] },
      }),
    );
  }

  const output = tool
    ? [{ type: "function_call", id: itemId, call_id: callId, name: TOOL_NAME, arguments: TOOL_ARGS }]
    : [{ type: "message", id: itemId, role: "assistant", status: "completed", content: [{ type: "output_text", text }] }];

  frames.push(
    sse("response.completed", {
      type: "response.completed",
      response: {
        id,
        object: "response",
        created_at: Math.floor(Date.now() / 1000),
        model: "mock-1",
        status: "completed",
        output,
        usage: {
          input_tokens: 7,
          input_tokens_details: null,
          output_tokens: 3,
          output_tokens_details: null,
          total_tokens: 10,
        },
      },
    }),
  );
  return frames.join("");
}

Bun.serve({
  hostname: "127.0.0.1",
  port: PORT,
  idleTimeout: 120,
  async fetch(req) {
    const url = new URL(req.url);
    if (url.pathname === "/healthz") return new Response("ok");
    const raw = Buffer.from(await req.arrayBuffer());
    let body: unknown = null;
    const enc = (req.headers.get("content-encoding") ?? "").toLowerCase();
    try {
      const text = enc.includes("zstd") ? new TextDecoder().decode(Bun.zstdDecompressSync(raw)) : raw.toString("utf8");
      body = JSON.parse(text);
    } catch {
      body = null;
    }
    const n = ++ordinal;
    writeFileSync(join(RECORDS, `${String(n).padStart(3, "0")}.json`), JSON.stringify({ url: url.pathname, encoding: enc, body }, null, 2));
    const stream = buildStream(n);
    console.error(`mock: request ${n} (${url.pathname}) -> ${n === TOOL_TURN ? "function_call" : `"ack ${WORDS[(n - 1) % WORDS.length]}"`}`);
    return new Response(stream, {
      headers: { "content-type": "text/event-stream", "cache-control": "no-cache", connection: "keep-alive" },
    });
  },
});

console.error(`mock: listening on 127.0.0.1:${PORT}, records in ${RECORDS}, tool turn = ${TOOL_TURN || "off"}`);
