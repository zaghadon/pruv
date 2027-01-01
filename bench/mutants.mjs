#!/usr/bin/env node
// Does each check have teeth? Breaks one guard at a time in an app that passes,
// and requires exactly the matching checks to fail.
//
//   node bench/mutants.mjs lantern    a Laravel app where every customer is their own tenant
//   node bench/mutants.mjs fieldwork  a Laravel app with teams, global scopes and policies
//   node bench/mutants.mjs laravel    authz-bench's Laravel app
//   node bench/mutants.mjs next       authz-bench's Next.js app, all guards in one build
//
// The first two need `cargo build --release`, Node 22, PHP 8.3 with pdo_sqlite and
// Composer. The last two have the requirements of measure.mjs. KEEP=1 keeps the
// scratch copy.
import { cpSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import * as faults from "./faults.mjs";
import { base, carry, clone, here, materialize, needDisk, pruv, sh, skeleton, stacks, withDatabase, work } from "./lib.mjs";

function edit(dir, [file, from, to]) {
  if (file.includes("*")) file = "prisma/migrations/" + readFileSync(join(work, "migration-name"), "utf8");
  const path = join(dir, file);
  const before = readFileSync(path, "utf8");
  if (!before.includes(from)) throw new Error(`mutant does not apply: ${file} has no ${JSON.stringify(from)}`);
  writeFileSync(path, before.replace(from, () => to));
  return [path, before];
}

const failing = (report) => report.laws.flatMap((l) => l.checks.filter((c) => c.outcome === "violated").map((c) => `${l.id}/${c.check} ${c.route}`));
const unsettled = (report) => report.laws.flatMap((l) => l.checks.filter((c) => c.outcome === "inconclusive").map((c) => `${l.id}/${c.check} ${c.route}: ${c.reason}`));

const which = process.argv[2];
const mutants = { ...faults }[which];
if (!mutants) throw new Error("say which: laravel, next, fieldwork or lantern");
const own = ["fieldwork", "lantern"].includes(which);
const app = which === "next" ? "nextjs-prisma" : "laravel-eloquent";
needDisk();
const dir = join(work, `mutants-${which}`);
let actors = join(here, "actors.json");
if (own) {
  const from = await skeleton();
  rmSync(dir, { recursive: true, force: true });
  await clone(from, dir);
  // Keep Laravel's skeleton, replace the whole application.
  for (const path of ["app/Http", "app/Models", "database", "routes/web.php"]) rmSync(join(dir, path), { recursive: true, force: true });
  cpSync(join(here, which), dir, { recursive: true });
  actors = join(dir, "pruv.actors.json");
} else {
  await base(app);
  await materialize(app, "fixed", dir);
  await carry(app, dir);
}
if (which === "next") {
  const { stdout } = await sh(dir, {}, "sh", "-c", "cd prisma/migrations && ls */migration.sql");
  writeFileSync(join(work, "migration-name"), stdout.trim());
}

let bad = 0;
const verdict = (name, report, expected) => {
  const got = failing(report);
  const missed = expected.filter((e) => !got.includes(e));
  const extra = got.filter((g) => !expected.includes(g));
  const open = unsettled(report);
  const ok = !missed.length && !extra.length;
  bad += ok ? 0 : 1;
  console.log(`${ok ? "ok    " : "WRONG "} ${name}: ${expected.length} expected, ${got.length} violated, ${report.totals.held} held, ${open.length} inconclusive`);
  for (const m of missed) console.log(`         missed      ${m}`);
  for (const e of extra) console.log(`         unexpected  ${e}`);
  for (const o of open) console.log(`         inconclusive ${o}`);
};
const check = async (running, rescan = true) => {
  const report = join(work, `mutants-${which}.json`);
  if (rescan) await sh(dir, running.env, pruv, "scan", dir, "--force");
  await sh(dir, running.env, pruv, "check", dir, "--actors", actors, "--report", report, ...running.args);
  return JSON.parse(readFileSync(report, "utf8"));
};

async function breakOneByOne(running, rescan) {
  verdict("unchanged app", await check(running), []);
  for (const [name, edits, expected] of mutants) {
    const undo = edits.map((e) => edit(dir, e));
    verdict(name, await check(running, rescan), expected);
    undo.reverse().forEach(([path, text]) => writeFileSync(path, text));
  }
}

try {
  if (own) {
    // Their phpunit.xml names an in-memory database, which pruv fills by itself.
    await breakOneByOne({ env: { APP_KEY: "base64:cHJ1di1iZW5jaC10ZXN0LWtleS0wMDAwMDAwMDAwMDA=", LOG_CHANNEL: "stderr" }, args: [] }, which === "fieldwork");
  } else await withDatabase(`pruv_mutants_${which}`, async (database) => {
    if (which === "next") {
      const [name, edits, expected] = mutants[0];
      edits.forEach((e) => edit(dir, e));
      const running = await stacks[app].start(dir, database, 3230);
      try {
        verdict(name, await check(running), expected);
      } finally {
        running.stop();
      }
      return;
    }
    const running = await stacks[app].start(dir, database);
    await breakOneByOne(running, true);
  });
} finally {
  if (process.env.KEEP !== "1") rmSync(dir, { recursive: true, force: true });
}
process.exit(bad ? 1 : 0);
