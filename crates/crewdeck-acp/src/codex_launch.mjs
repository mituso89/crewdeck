#!/usr/bin/env node
import { spawn } from "node:child_process";
import fs from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";

const plan = JSON.parse(fs.readFileSync(new URL("./codex-launch.json", import.meta.url), "utf8"));

function adapterEntry() {
  const names = process.platform === "win32" ? ["codex-acp.cmd", "codex-acp"] : ["codex-acp"];
  for (const dir of (process.env.PATH ?? "").split(path.delimiter)) {
    if (!dir) continue;
    for (const name of names) {
      const entry = path.join(dir, name);
      if (fs.existsSync(entry)) return fs.realpathSync(entry);
    }
  }
  return null;
}

function fail(message) {
  process.stderr.write(`crewdeck codex launcher: ${message}\n`);
  process.exit(127);
}

const entry = adapterEntry();
if (entry === null) fail("codex-acp is not on PATH");
let codex;
try {
  codex = createRequire(entry).resolve("@openai/codex/bin/codex.js");
} catch (error) {
  fail(`cannot find the Codex package of ${entry}: ${error.message}`);
}

const scope = path.dirname(path.dirname(path.dirname(codex)));
const quote = (text) => JSON.stringify(text);
const table = (entries) =>
  `{${Object.entries(entries)
    .map(([key, value]) => `${quote(key)}=${typeof value === "string" ? quote(value) : table(value)}`)
    .join(",")}}`;
const filesystem = { [scope]: "read", ...plan.filesystem };
const args = [
  ...process.argv.slice(2),
  ...plan.args,
  "-c",
  `permissions.${plan.profile}.filesystem=${table(filesystem)}`,
];

const child = spawn(process.execPath, [codex, ...args], { stdio: "inherit" });
for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) {
  process.on(signal, () => child.kill(signal));
}
child.on("error", (error) => fail(error.message));
child.on("exit", (code, signal) => process.exit(code ?? (signal ? 1 : 0)));
