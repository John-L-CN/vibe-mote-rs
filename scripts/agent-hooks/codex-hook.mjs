#!/usr/bin/env node
/**
 * VibeMote <-> Codex / ChatGPT desktop hook bridge.
 *
 * Registered in ~/.codex/hooks.json by install-codex-hooks.mjs.
 * Codex runs this script once per lifecycle event, passing the hook payload as
 * JSON on stdin. We map the event to a VibeMote AgentStatusPayload and POST it
 * to the local VibeMote console (127.0.0.1:18787, scanning up to 18802).
 *
 * Contract with Codex:
 *   - stdout must stay empty (Codex parses hook stdout as protocol output);
 *   - exit code must stay 0 so the hook never blocks a tool call.
 *
 * Usage: node codex-hook.mjs <HookEventName>
 */

import fs from "node:fs";
import http from "node:http";

const EVENT = normalizeEvent(process.argv[2] || "");

/** Optional diagnostics: set VIBEMOTE_CODEX_HOOK_DEBUG=<file> to trace hook runs. */
function debugLog(line) {
  const file = process.env.VIBEMOTE_CODEX_HOOK_DEBUG;
  if (!file) return;
  try {
    fs.appendFileSync(
      file,
      `${new Date().toISOString()} pid=${process.pid} argv=${JSON.stringify(process.argv.slice(2))} ${line}\n`
    );
  } catch {
    /* ignore */
  }
}

/** EventName -> AgentStatus mapping. ttl in seconds (0 = never expires). */
const EVENTS = {
  userpromptsubmit: {
    state: "thinking",
    summary: "Processing prompt",
    ttl: 1800,
  },
  pretooluse: {
    state: "tool_use",
    summary: "Running tool",
    ttl: 1800,
    withTool: true,
  },
  permissionrequest: {
    state: "waiting_approval",
    summary: "Waiting for approval",
    ttl: 1800,
    withTool: true,
    attention: true,
  },
  posttooluse: {
    state: "thinking",
    summary: "Tool finished",
    ttl: 1800,
  },
  stop: {
    state: "done",
    summary: "Turn finished",
    ttl: 30,
  },
  interrupt: {
    state: "idle",
    summary: "Interrupted",
    ttl: 30,
  },
  sessionend: {
    state: "idle",
    summary: "Session ended",
    ttl: 30,
  },
  sessionstart: {
    state: "idle",
    summary: "Session started",
    ttl: 30,
  },
};

function normalizeEvent(name) {
  return String(name || "")
    .trim()
    .toLowerCase()
    .replace(/[^a-z]/g, "");
}

function readStdin(timeoutMs = 400) {
  return new Promise((resolve) => {
    let data = "";
    let settled = false;
    const finish = () => {
      if (settled) return;
      settled = true;
      try {
        process.stdin.pause();
      } catch {
        /* ignore */
      }
      resolve(data);
    };
    try {
      process.stdin.setEncoding("utf8");
      process.stdin.on("data", (chunk) => {
        if (data.length < 262144) data += chunk;
        if (data.length >= 262144) finish();
      });
      process.stdin.on("end", finish);
      process.stdin.on("error", finish);
    } catch {
      finish();
      return;
    }
    const timer = setTimeout(finish, timeoutMs);
    if (typeof timer.unref === "function") timer.unref();
  });
}

function parseInput(raw) {
  const text = String(raw || "").trim();
  if (!text) return {};
  try {
    const v = JSON.parse(text);
    return v && typeof v === "object" ? v : {};
  } catch {
    return {};
  }
}

function toolNameOf(input) {
  const raw =
    input.tool_name ??
    input.toolName ??
    (input.tool && (input.tool.name || input.tool.type)) ??
    "";
  return String(raw || "").trim().slice(0, 60);
}

function buildPayload(spec, input) {
  const tool = spec.withTool ? toolNameOf(input) : "";
  const summary =
    spec.withTool && tool ? `${spec.summary}: ${tool}` : spec.summary;
  const payload = {
    agent: "chatgpt",
    state: spec.state,
    title: "ChatGPT",
    summary,
    needs_attention: Boolean(spec.attention),
    ttl_secs: spec.ttl,
    updated_at_ms: Date.now(),
  };
  if (tool) payload.tool = tool;
  return payload;
}

function postStatus(port, body, timeoutMs) {
  return new Promise((resolve) => {
    let done = false;
    const finish = (ok) => {
      if (done) return;
      done = true;
      resolve(ok);
    };
    let req;
    try {
      req = http.request(
        {
          host: "127.0.0.1",
          port,
          path: "/api/agent/status",
          method: "POST",
          headers: {
            "Content-Type": "application/json",
            "Content-Length": Buffer.byteLength(body),
          },
        },
        (res) => {
          res.resume();
          res.on("end", () => finish(res.statusCode >= 200 && res.statusCode < 300));
          res.on("error", () => finish(false));
        }
      );
    } catch {
      finish(false);
      return;
    }
    req.setTimeout(timeoutMs, () => {
      try {
        req.destroy();
      } catch {
        /* ignore */
      }
      finish(false);
    });
    req.on("error", () => finish(false));
    req.end(body);
  });
}

async function main() {
  const spec = EVENTS[EVENT];
  debugLog(`start event=${EVENT} known=${Boolean(spec)}`);
  if (!spec) return;

  const raw = await readStdin();
  debugLog(`stdin=${JSON.stringify(raw.slice(0, 400))}`);
  const input = parseInput(raw);
  const body = JSON.stringify(buildPayload(spec, input));

  const envPort = Number(process.env.VIBEMOTE_PORT || 0);
  let ports = [];
  if (envPort > 0) {
    ports = [envPort];
  } else {
    for (let p = 18787; p <= 18802; p += 1) ports.push(p);
  }

  for (const port of ports) {
    // 350 ms per port: the console lives on the first port when running.
    // eslint-disable-next-line no-await-in-loop
    if (await postStatus(port, body, 350)) {
      debugLog(`posted port=${port} body=${body}`);
      return;
    }
  }
  debugLog("post failed on all ports");
}

main()
  .catch(() => {})
  .finally(() => process.exit(0));
