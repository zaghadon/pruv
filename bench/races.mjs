#!/usr/bin/env node
// Are the races that Lean finds real? pruv's tests hold on Fieldwork, and the
// model says that two requests at once can take a work order out of a final
// state. This starts the app with several workers, sends the two requests of the
// counterexample together, and counts how often both get through. Then it closes
// the gap in the code, and expects a proof and no such case.
//
//   node bench/races.mjs
//
// Needs what mutants.mjs fieldwork needs, and Lean. ROUNDS=150 by default.
import { spawn } from "node:child_process";
import { cpSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { join } from "node:path";
import { clone, here, pruv, sh, skeleton, work } from "./lib.mjs";

const ROUNDS = Number(process.env.ROUNDS ?? 150);
const AT_ONCE = 3;
const dir = join(work, "races-fieldwork");
const from = await skeleton();
rmSync(dir, { recursive: true, force: true });
await clone(from, dir);
for (const path of ["app/Http", "app/Models", "database", "routes/web.php"]) rmSync(join(dir, path), { recursive: true, force: true });
cpSync(join(here, "fieldwork"), dir, { recursive: true });

const KEY = "base64:cHJ1di1iZW5jaC10ZXN0LWtleS0wMDAwMDAwMDAwMDA=";
const file = join(dir, "database/database.sqlite");
writeFileSync(file, "");
const env = {
  APP_KEY: KEY, APP_ENV: "local", LOG_CHANNEL: "null", BCRYPT_ROUNDS: "4", SESSION_DRIVER: "array", CACHE_STORE: "array",
  DB_CONNECTION: "sqlite", DB_DATABASE: file, DB_BUSY_TIMEOUT: "5000", DB_JOURNAL_MODE: "wal", PHP_CLI_SERVER_WORKERS: "8",
};
const port = await new Promise((resolve) => {
  const probe = createServer().listen(0, "127.0.0.1", () => { const { port } = probe.address(); probe.close(() => resolve(port)); });
});
const url = `http://127.0.0.1:${port}/api/v1`;
const people = JSON.parse(readFileSync(join(dir, "pruv.actors.json"), "utf8")).actors;

const law = "LEGAL-TRANSITIONS-001";
async function verify() {
  await sh(dir, {}, pruv, "scan", dir, "--force");
  await sh(dir, { APP_KEY: KEY, LOG_CHANNEL: "stderr" }, pruv, "verify", dir);
  const { entries, totals } = JSON.parse(readFileSync(join(dir, "pruv-manifest.json"), "utf8"));
  const states = entries.filter((e) => e.law === law);
  return { totals, standing: [...new Set(states.map((e) => e.standing))], held: states.flatMap((e) => e.tests).filter((t) => t.outcome === "held").length };
}

async function race(rounds) {
  const send = async (method, path, token, body) => {
    const response = await fetch(url + path, {
      method, body: body && JSON.stringify(body),
      headers: { accept: "application/json", "content-type": "application/json", ...(token && { authorization: `Bearer ${token}` }) },
    });
    return { ok: response.ok, status: response.status, body: await response.json().catch(() => null) };
  };
  const { identifier: email, password } = people[0];
  const token = (await send("POST", "/auth/token", null, { email, password })).body.data.access_token;
  const count = { both: 0, one: 0, other: 0 };
  const round = async () => {
    const made = await send("POST", "/work-orders", token, { title: "race", priority: "low" });
    const id = made.body?.data?.id ?? made.body?.id;
    if (!id) throw new Error(`cannot create a work order: ${made.status} ${JSON.stringify(made.body).slice(0, 300)}`);
    await send("POST", `/work-orders/${id}/start`, token);
    const [finish, cancel] = await Promise.all(["finish", "void"].map((a) => send("POST", `/work-orders/${id}/${a}`, token)));
    count[finish.ok && cancel.ok ? "both" : finish.ok !== cancel.ok ? "one" : "other"] += 1;
  };
  for (let done = 0; done < rounds; done += AT_ONCE) await Promise.all(Array.from({ length: Math.min(AT_ONCE, rounds - done) }, round));
  return count;
}

let server;
let bad = 0;
const stop = () => server && process.kill(-server.pid);
async function start() {
  server = spawn("php", ["-S", `127.0.0.1:${port}`, join(dir, "vendor/laravel/framework/src/Illuminate/Foundation/resources/server.php")], {
    cwd: join(dir, "public"), env: { ...process.env, ...env }, stdio: "ignore", detached: true,
  });
  for (let i = 0; i < 80; i += 1) {
    if (await fetch(`${url}/charges`, { headers: { accept: "application/json" } }).then(() => true, () => false)) break;
    await new Promise((r) => setTimeout(r, 100));
  }
}
const expect = (what, ok) => { bad += ok ? 0 : 1; console.log(`${ok ? "ok    " : "WRONG "} ${what}`); };
try {
  await sh(dir, env, "php", "artisan", "migrate", "--force");
  await sh(dir, env, "php", "artisan", "db:seed", "--force");
  await start();

  const [before, live] = [await verify(), await race(ROUNDS)];
  console.log(`as written: ${before.held} state checks held, the model says ${before.standing.join(", ")}`);
  console.log(`            ${ROUNDS} times finish and void at once: both accepted ${live.both}, one ${live.one}, neither ${live.other}`);
  expect("the tests hold and the model finds a race", before.held > 0 && before.standing.join() === "race");
  expect("the race happens on a running server", live.both > 0);

  // Ask for the state in the statement that writes it.
  const service = join(dir, "app/Services/WorkOrderLifecycle.php");
  let code = readFileSync(service, "utf8");
  const swap = (from, to) => { if (!code.includes(from)) throw new Error(`no ${from}`); code = code.replace(from, () => to); };
  const move = (states, to) => `$moved = WorkOrder::whereKey($order->id)->whereIn('state', [${states.map((s) => `WorkOrderState::${s}`).join(", ")}])->update(['state' => WorkOrderState::${to}]);\n        abort_if($moved === 0, 409);\n        $order->refresh();`;
  swap("$order->update(['state' => WorkOrderState::Active]);", move(["Draft"], "Active"));
  swap("$order->state = WorkOrderState::Done;\n        $order->save();", move(["Active"], "Done"));
  swap("$order->update(['state' => WorkOrderState::Void]);", move(["Draft", "Active"], "Void"));
  writeFileSync(service, code);
  // PHP keeps serving the old code for up to two seconds after a file changes.
  stop();
  await new Promise((done) => server.once("exit", done));
  await start();

  const [after, fixed] = [await verify(), await race(4 * ROUNDS)];
  console.log(`\nwith the state asked for in the write: ${after.held} state checks held, the model says ${after.standing.join(", ")}`);
  console.log(`            ${4 * ROUNDS} times finish and void at once: both accepted ${fixed.both}, one ${fixed.one}, neither ${fixed.other}`);
  expect("the law is proved, and its checks hold", after.standing.join() === "proved-and-tested");
  expect("the race is gone", fixed.both === 0 && fixed.one > 0);
  console.log(`\nall laws: ${Object.entries(after.totals).filter(([, n]) => n).map(([k, n]) => `${k} ${n}`).join(", ")}`);
} finally {
  stop();
  if (process.env.KEEP !== "1") rmSync(dir, { recursive: true, force: true });
}
process.exit(bad ? 1 : 0);
