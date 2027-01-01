#!/usr/bin/env node
// Can pruv prove a broken app right? Plants each fault of faults.mjs in the
// source, and requires that no law the fault breaks is still proved.
//
//   node bench/proofs.mjs
//
// Reads source only, so it needs no PHP and no database: `cargo build --release`,
// Node 22 and Lean. Set PRUV_LEAN if `lean` is not on the path. The two apps of
// authz-bench are included when it is there.
import { cpSync, existsSync, globSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { availableParallelism, tmpdir } from "node:os";
import { join } from "node:path";
import * as faults from "./faults.mjs";
import { bench, here, pruv, sh } from "./lib.mjs";

const apps = { lantern: join(here, "lantern"), fieldwork: join(here, "fieldwork"), laravel: join(bench, "apps/laravel-eloquent"), next: join(bench, "apps/nextjs-prisma") };
const work = mkdtempSync(join(tmpdir(), "pruv-proofs-"));
const heavy = /\/(node_modules|vendor|variants|\.next)(\/|$)/;
let bad = 0;
/** Runs jobs side by side, and leaves half of the machine alone. */
const limit = Math.max(2, Math.floor(availableParallelism() / 2));
let [busy, waiting] = [0, []];
const turn = async (job) => {
  if (busy >= limit) await new Promise((go) => waiting.push(go));
  busy += 1;
  try { return await job(); } finally { busy -= 1; waiting.shift()?.(); }
};

/** `LAW/check POST /x (on done Order)` names the law and the route. */
const claimOf = (check) => {
  const [, law, route, part] = check.match(/^([^/]+)\/\S+ (\S+ \S+)(?: (\(.*\)))?$/);
  return [law, route, part?.startsWith("(on ") ? "" : part ?? ""].join(" ").trim();
};
const edit = (dir, [file, from, to]) => {
  const path = file.includes("*") ? globSync(join(dir, file, "migration.sql"))[0] : join(dir, file);
  const text = readFileSync(path, "utf8");
  if (!text.includes(from)) throw new Error(`fault does not apply: ${file} has no ${JSON.stringify(from)}`);
  writeFileSync(path, text.replace(from, () => to));
};
async function standings(dir, binding) {
  const record = `${dir}.manifest.json`;
  await sh(dir, {}, pruv, "prove", dir, "--binding", binding, "--out", `${dir}.proof`, "--manifest", record);
  const { entries } = JSON.parse(readFileSync(record, "utf8"));
  return new Map(entries.map((e) => [[e.law, e.route, e.part].filter(Boolean).join(" "), e.standing]));
}

async function one(app, committed, before, [name, edits, checks], n) {
  const dir = join(work, `${app}-${n}`);
  cpSync(join(work, app), dir, { recursive: true });
  for (const e of edits) edit(dir, e);
  const says = [];
  // With the binding from before the fault, as in a project that commits it, and with a scan of the broken app.
  const own = edits.some(([file]) => file === "pruv.json") ? join(dir, "pruv.json") : committed;
  const after = await standings(dir, own);
  await sh(dir, {}, pruv, "scan", dir, "--force");
  const cold = await standings(dir, join(dir, "pruv.json"));
  for (const claim of new Set(checks.map(claimOf))) {
    const [now, fresh] = [after.get(claim), cold.get(claim)];
    if (now === "proved" || fresh === "proved") bad += 1;
    says.push(`${now === "proved" || fresh === "proved" ? "WRONG " : "      "} ${claim}: ${before.get(claim) ?? "no claim"} -> ${now ?? "no claim"}, scanned afresh: ${fresh ?? "no claim"}`);
  }
  const broken = new Set(checks.map(claimOf));
  for (const [claim, standing] of after) {
    if (!broken.has(claim) && before.get(claim) !== standing) says.push(`       also changed: ${claim}: ${before.get(claim) ?? "no claim"} -> ${standing}`);
  }
  return `${app}: ${name}\n${says.join("\n")}`;
}

try {
  const found = Object.entries(apps).filter(([, from]) => existsSync(from));
  const runs = await Promise.all(found.map(async ([app, from]) => {
    const dir = join(work, app);
    cpSync(from, dir, { recursive: true, filter: (path) => !heavy.test(path.slice(from.length)) });
    await sh(dir, {}, pruv, "scan", dir, "--force");
    const committed = join(work, `${app}.binding.json`);
    cpSync(join(dir, "pruv.json"), committed);
    const before = await standings(dir, committed);
    const count = {};
    for (const s of before.values()) count[s] = (count[s] ?? 0) + 1;
    const lines = [`${app}, unchanged: ${Object.entries(count).map(([s, n]) => `${n} ${s}`).join(", ")}`];
    lines.push(...await Promise.all(faults[app].map((fault, n) => turn(() => one(app, committed, before, fault, n)))));
    return lines.join("\n");
  }));
  console.log(runs.join("\n\n"));
  console.log(bad ? `\n${bad} broken laws were proved` : "\nno broken law was proved");
} finally {
  rmSync(work, { recursive: true, force: true });
}
process.exit(bad ? 1 : 0);
