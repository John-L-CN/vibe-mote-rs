#!/usr/bin/env node
/**
 * Install VibeMote status hooks into Codex / ChatGPT desktop (Windows).
 *
 * What it does (idempotent, zero dependencies):
 *   1. Merges hook entries into <CODEX_HOME>/hooks.json so the Codex lifecycle
 *      events (UserPromptSubmit / PreToolUse / PermissionRequest / PostToolUse /
 *      Stop / Interrupt / SessionEnd) invoke codex-hook.mjs via node.
 *   2. Asks a short-lived `codex app-server` (hooks/list) for each hook's key
 *      and content hash, then writes the matching `[hooks.state.'<key>']`
 *      trust tables into <CODEX_HOME>/config.toml. This is the same trust the
 *      Codex TUI writes when you approve hooks in /hooks.
 *   3. Re-runs hooks/list and verifies every VibeMote hook is trusted.
 *
 * Usage:
 *   node install-codex-hooks.mjs [--check] [--home DIR] [--codex EXE] [--workspace DIR]
 */

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import readline from "node:readline";
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const HOOK_SCRIPT = path.join(__dirname, "codex-hook.mjs");
const HOOK_MARK = "codex-hook.mjs";
const BLOCK_BEGIN = "# >>> vibemote-codex-hooks >>>";
const BLOCK_END = "# <<< vibemote-codex-hooks <<<";

/** [eventName, needsMatcher, note] */
const EVENTS = [
  ["UserPromptSubmit", false, "thinking"],
  ["PreToolUse", true, "tool_use"],
  ["PermissionRequest", true, "waiting_approval + attention"],
  ["PostToolUse", true, "thinking"],
  ["Stop", false, "done"],
  ["Interrupt", false, "idle"],
  ["SessionEnd", false, "idle"],
];

function parseArgs(argv) {
  const out = { check: false, home: "", codex: "", workspace: "" };
  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i];
    if (a === "--check") out.check = true;
    else if (a === "--home") out.home = argv[++i] || "";
    else if (a === "--codex") out.codex = argv[++i] || "";
    else if (a === "--workspace") out.workspace = argv[++i] || "";
    else if (a === "--help" || a === "-h") out.help = true;
  }
  return out;
}

function usage() {
  console.log(
    "Usage: node install-codex-hooks.mjs [--check] [--home DIR] [--codex EXE] [--workspace DIR]"
  );
}

function backupFile(file) {
  if (!fs.existsSync(file)) return "";
  const stamp = new Date()
    .toISOString()
    .replace(/[-:T]/g, "")
    .slice(0, 14);
  const dst = `${file}.bak-vibemote-${stamp}`;
  fs.copyFileSync(file, dst);
  return dst;
}

function findCodexExe(explicit) {
  const candidates = [];
  if (explicit) candidates.push(explicit);
  if (process.env.CODEX_EXE) candidates.push(process.env.CODEX_EXE);

  const local = process.env.LOCALAPPDATA || "";
  const binRoot = path.join(local, "OpenAI", "Codex", "bin");
  if (binRoot && fs.existsSync(binRoot)) {
    for (const name of fs.readdirSync(binRoot)) {
      const exe = path.join(binRoot, name, "codex.exe");
      if (fs.existsSync(exe)) candidates.push(exe);
    }
  }
  for (const dir of (process.env.PATH || "").split(path.delimiter)) {
    if (!dir) continue;
    const exe = path.join(dir, "codex.exe");
    if (fs.existsSync(exe)) candidates.push(exe);
  }
  candidates.sort((a, b) => {
    const ma = fs.existsSync(a) ? fs.statSync(a).mtimeMs : 0;
    const mb = fs.existsSync(b) ? fs.statSync(b).mtimeMs : 0;
    return mb - ma;
  });
  return candidates.find((p) => fs.existsSync(p)) || "";
}

/**
 * Returns a node.exe path without spaces on Windows. If node lives under
 * "C:\Program Files\...", hardlink it into %LOCALAPPDATA%\VibeMote (same
 * volume, no extra disk space, no admin rights needed). Hardlink failure
 * simply falls back to the original path (handled by commandFor below).
 */
function windowsNodePath() {
  if (process.platform !== "win32") return process.execPath;
  if (!/\s/.test(process.execPath)) return process.execPath;
  try {
    const dir = path.join(process.env.LOCALAPPDATA || os.tmpdir(), "VibeMote");
    fs.mkdirSync(dir, { recursive: true });
    const link = path.join(dir, "node.exe");
    let same = false;
    try {
      const a = fs.statSync(process.execPath);
      const b = fs.statSync(link);
      same = a.ino === b.ino && a.dev === b.dev;
    } catch {
      same = false;
    }
    if (!same) {
      try {
        fs.unlinkSync(link);
      } catch {
        /* ignore */
      }
      fs.linkSync(process.execPath, link);
    }
    if (fs.existsSync(link) && !/\s/.test(link)) return link;
  } catch {
    /* fall through */
  }
  return process.execPath;
}

function psQuote(s) {
  return `'${String(s).replace(/'/g, "''")}'`;
}

/**
 * Codex executes hook commands through a shell (on Windows the exact wrapper
 * is not guaranteed), so the Windows command avoids quotes entirely when a
 * space-free node path is available. Otherwise we emit an explicit PowerShell
 * call, which both cmd.exe and PowerShell can launch.
 */
function commandFor(eventName) {
  const generic = `"${process.execPath}" "${HOOK_SCRIPT}" ${eventName}`;
  let windows;
  if (process.platform === "win32") {
    const nodePath = windowsNodePath();
    if (!/\s/.test(nodePath) && !/\s/.test(HOOK_SCRIPT)) {
      windows = `${nodePath} ${HOOK_SCRIPT} ${eventName}`;
    } else {
      windows = `powershell -NoProfile -ExecutionPolicy Bypass -Command "& ${psQuote(
        nodePath
      )} ${psQuote(HOOK_SCRIPT)} ${eventName}"`;
    }
  }
  return { command: generic, commandWindows: windows };
}

function mergeHooks(hooksObj, { remove = false } = {}) {
  let changed = false;
  if (!hooksObj.hooks || typeof hooksObj.hooks !== "object") {
    hooksObj.hooks = {};
    changed = true;
  }
  const hooks = hooksObj.hooks;

  for (const [eventName, needsMatcher] of EVENTS) {
    const list = Array.isArray(hooks[eventName]) ? hooks[eventName] : [];
    if (!Array.isArray(hooks[eventName])) {
      hooks[eventName] = list;
      changed = true;
    }
    let found = false;
    for (const group of list) {
      if (!group || !Array.isArray(group.hooks)) continue;
      for (let i = group.hooks.length - 1; i >= 0; i -= 1) {
        const h = group.hooks[i];
        if (h && typeof h.command === "string" && h.command.includes(HOOK_MARK)) {
          if (remove) {
            group.hooks.splice(i, 1);
            changed = true;
          } else {
            const cmd = commandFor(eventName);
            if (h.command !== cmd.command) {
              h.command = cmd.command;
              changed = true;
            }
            if (cmd.commandWindows) {
              if (h.commandWindows !== cmd.commandWindows) {
                h.commandWindows = cmd.commandWindows;
                changed = true;
              }
            } else if (h.commandWindows !== undefined) {
              delete h.commandWindows;
              changed = true;
            }
            if (h.type !== "command") {
              h.type = "command";
              changed = true;
            }
            found = true;
          }
        }
      }
    }
    if (remove) continue;
    if (!found) {
      const cmd = commandFor(eventName);
      const handler = { type: "command", command: cmd.command };
      if (cmd.commandWindows) handler.commandWindows = cmd.commandWindows;
      const group = needsMatcher ? { matcher: "*", hooks: [handler] } : { hooks: [handler] };
      list.push(group);
      changed = true;
    }
  }
  return changed;
}

function runHooksList(codexExe, codexHome, workspace) {
  return new Promise((resolve, reject) => {
    const env = { ...process.env, CODEX_HOME: codexHome };
    const child = spawn(codexExe, ["app-server"], {
      env,
      cwd: workspace,
      stdio: ["pipe", "pipe", "pipe"],
      windowsHide: true,
    });
    const rl = readline.createInterface({ input: child.stdout });
    const pending = new Map();
    let stderr = "";
    let settled = false;

    const finish = (err, value) => {
      if (settled) return;
      settled = true;
      try {
        rl.close();
      } catch {
        /* ignore */
      }
      try {
        child.kill();
      } catch {
        /* ignore */
      }
      if (err) reject(err);
      else resolve(value);
    };

    const send = (obj) => {
      child.stdin.write(`${JSON.stringify(obj)}\n`);
    };

    rl.on("line", (line) => {
      let msg;
      try {
        msg = JSON.parse(line);
      } catch {
        return;
      }
      if (msg && msg.id != null && pending.has(msg.id)) {
        const { ok, fail } = pending.get(msg.id);
        pending.delete(msg.id);
        if (msg.error) fail(new Error(`app-server error: ${JSON.stringify(msg.error)}`));
        else ok(msg.result);
      }
    });
    child.stderr.on("data", (d) => {
      if (stderr.length < 8192) stderr += d.toString("utf8");
    });
    child.on("error", (e) => finish(e));
    child.on("exit", (code) => {
      if (!settled && pending.size > 0) {
        finish(new Error(`codex app-server exited (${code}) before replying: ${stderr.trim()}`));
      }
    });

    const request = (id, method, params, timeoutMs) =>
      new Promise((ok, fail) => {
        pending.set(id, { ok, fail });
        send({ jsonrpc: "2.0", id, method, params });
        const timer = setTimeout(() => {
          if (pending.has(id)) {
            pending.delete(id);
            fail(new Error(`timed out waiting for ${method}`));
          }
        }, timeoutMs);
        if (typeof timer.unref === "function") timer.unref();
      });

    (async () => {
      try {
        await request(
          1,
          "initialize",
          { clientInfo: { name: "vibemote-hook-installer", version: "1.0.0" } },
          20000
        );
        const result = await request(2, "hooks/list", { cwds: [workspace] }, 20000);
        finish(null, result);
      } catch (e) {
        finish(e);
      }
    })();
  });
}

function pickVibemoteHooks(listResult) {
  const all = [];
  const data = (listResult && listResult.data) || [];
  for (const entry of data) {
    for (const hook of entry.hooks || []) {
      if (String(hook.command || "").includes(HOOK_MARK)) all.push(hook);
    }
  }
  return all;
}

function tomlKeyString(key) {
  if (!key.includes("'") && !key.includes("\n") && !key.includes("\r")) {
    return `'${key}'`;
  }
  return JSON.stringify(key);
}

function removeBlock(text) {
  const start = text.indexOf(BLOCK_BEGIN);
  if (start < 0) return text;
  const end = text.indexOf(BLOCK_END, start);
  if (end < 0) return text;
  let tail = end + BLOCK_END.length;
  if (text[tail] === "\r") tail += 1;
  if (text[tail] === "\n") tail += 1;
  return text.slice(0, start) + text.slice(tail);
}

function stripExistingTables(text, keys) {
  const lines = text.split(/\r?\n/);
  const out = [];
  let skipping = false;
  for (const line of lines) {
    const trimmed = line.trim();
    if (trimmed.startsWith("[") && trimmed.endsWith("]")) {
      const isOurs = keys.some((k) => trimmed === `[hooks.state.${tomlKeyString(k)}]`);
      skipping = isOurs;
      if (skipping) continue;
    }
    if (!skipping) out.push(line);
  }
  return out.join("\n");
}

function buildTrustBlock(hooks) {
  const parts = [BLOCK_BEGIN];
  for (const hook of hooks) {
    parts.push(`[hooks.state.${tomlKeyString(hook.key)}]`);
    parts.push(`trusted_hash = ${JSON.stringify(hook.currentHash)}`);
    parts.push(`trusted_content_hash = ${JSON.stringify(hook.currentHash)}`);
    parts.push("");
  }
  parts.push(BLOCK_END);
  return `${parts.join("\n")}\n`;
}

function printReport(hooks) {
  if (hooks.length === 0) {
    console.log("  (no VibeMote hooks found by codex app-server)");
    return;
  }
  for (const h of hooks) {
    console.log(
      `  ${String(h.eventName).padEnd(18)} trustStatus=${String(h.trustStatus).padEnd(10)} key=...${String(h.key).slice(-34)}`
    );
  }
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  if (args.help) {
    usage();
    return;
  }

  const codexHome = path.resolve(args.home || process.env.CODEX_HOME || path.join(os.homedir(), ".codex"));
  const hooksPath = path.join(codexHome, "hooks.json");
  const configPath = path.join(codexHome, "config.toml");
  const workspace = path.resolve(args.workspace || process.cwd());
  const codexExe = findCodexExe(args.codex);
  if (!codexExe) throw new Error("codex.exe not found (pass --codex <path>)");
  if (!fs.existsSync(codexHome)) fs.mkdirSync(codexHome, { recursive: true });

  console.log(`codex home : ${codexHome}`);
  console.log(`codex exe  : ${codexExe}`);
  console.log(`hook script: ${HOOK_SCRIPT}`);
  console.log(`workspace  : ${workspace}`);

  if (args.check) {
    const list = await runHooksList(codexExe, codexHome, workspace);
    const hooks = pickVibemoteHooks(list);
    printReport(hooks);
    const ok = hooks.length >= EVENTS.length && hooks.every((h) => h.trustStatus === "trusted");
    process.exitCode = ok ? 0 : 2;
    return;
  }

  // ---- 1) merge hooks.json ----
  let hooksObj = { hooks: {} };
  if (fs.existsSync(hooksPath)) {
    try {
      hooksObj = JSON.parse(fs.readFileSync(hooksPath, "utf8").replace(/^\uFEFF/, ""));
    } catch (e) {
      throw new Error(`cannot parse existing ${hooksPath}: ${e.message}`);
    }
  }
  const changed = mergeHooks(hooksObj);
  if (changed || !fs.existsSync(hooksPath)) {
    const bak = backupFile(hooksPath);
    if (bak) console.log(`backed up  : ${bak}`);
    fs.writeFileSync(hooksPath, `${JSON.stringify(hooksObj, null, 2)}\n`, "utf8");
    console.log(`hooks.json : updated (${EVENTS.length} VibeMote events)`);
  } else {
    console.log("hooks.json : already up to date");
  }

  // ---- 2) list hooks to obtain keys + hashes ----
  let list = await runHooksList(codexExe, codexHome, workspace);
  let hooks = pickVibemoteHooks(list);
  if (hooks.length < EVENTS.length) {
    // The just-started app-server may need a beat to observe the new file; retry once.
    await new Promise((r) => setTimeout(r, 600));
    list = await runHooksList(codexExe, codexHome, workspace);
    hooks = pickVibemoteHooks(list);
  }
  if (hooks.length === 0) {
    throw new Error("codex app-server did not report the VibeMote hooks from hooks.json");
  }

  // ---- 3) write trust state tables into config.toml ----
  const untrusted = hooks.filter((h) => h.trustStatus !== "trusted");
  if (untrusted.length === 0) {
    console.log("config.toml: hook trust already present");
  } else {
    const original = fs.existsSync(configPath) ? fs.readFileSync(configPath, "utf8") : "";
    const keys = hooks.map((h) => h.key);
    const withoutBlock = removeBlock(original.replace(/^\uFEFF/, ""));
    // Drop stale tables for our keys written by an earlier run / manual edit,
    // then append a fresh marker block (preserves the rest of config.toml).
    const base = stripExistingTables(withoutBlock, keys).replace(/\s+$/, "");
    const block = buildTrustBlock(hooks);
    const next = `${base}${base ? "\n\n" : ""}${block}`;
    if (next !== original) {
      const bak = backupFile(configPath);
      if (bak) console.log(`backed up  : ${bak}`);
      fs.writeFileSync(configPath, next, "utf8");
      console.log("config.toml: wrote hooks.state trust entries");
    }
  }

  // ---- 4) verify ----
  const verifyList = await runHooksList(codexExe, codexHome, workspace);
  const verified = pickVibemoteHooks(verifyList);
  console.log("verify hooks/list:");
  printReport(verified);
  const trustedCount = verified.filter((h) => h.trustStatus === "trusted").length;
  if (verified.length < EVENTS.length || trustedCount !== verified.length) {
    throw new Error(
      `hook trust verification failed (${trustedCount}/${verified.length} trusted, expected ${EVENTS.length})`
    );
  }
  console.log("OK: VibeMote hooks are installed and trusted.");
  console.log("Note: restart the ChatGPT desktop app so new threads pick up the hooks.");
}

main().catch((e) => {
  console.error(`ERROR: ${e && e.message ? e.message : e}`);
  process.exitCode = 1;
});
