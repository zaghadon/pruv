#!/usr/bin/env node
// Runs pruv against every variant of authz-bench and scores it against labels.yaml.
//
//   node bench/measure.mjs --app laravel-eloquent
//   node bench/measure.mjs --app nextjs-prisma
//
//   --variant <id>   one variant only
//   --keep           keep the scratch copies
//   --json <file>    write the scores
//
// AUTHZ_BENCH names the benchmark (default: ../authz-bench next to this project),
// PRUV_WORK the scratch folder (default: in the system temp directory).
//
// Needs `cargo build --release`, Node 22, pnpm, PHP 8.3 with pdo_pgsql, Composer,
// and a PostgreSQL server where you may create databases (PGHOST, PGPORT, PGUSER,
// PGPASSWORD).
//
// pruv sees only a variant's source tree and the test users. labels.yaml is
// used to score, never passed on.
import { readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join } from "node:path";
import { parseArgs } from "node:util";
import { base, bench, carry, here, materialize, needDisk, pruv, sh, stacks, withDatabase, work } from "./lib.mjs";

const { values: args } = parseArgs({
  options: { app: { type: "string" }, variant: { type: "string" }, json: { type: "string" }, keep: { type: "boolean", default: false } },
});
const { parse } = createRequire(join(bench, "runner/package.json"))("yaml");
const labels = parse(readFileSync(join(bench, "labels.yaml"), "utf8"));
// Builds are heavy, PHP checks are not.
const LANES = { "nextjs-prisma": 2, "laravel-eloquent": 4 };
const LAW = {
  "tenant-isolation": "TENANT-ISOLATION-001",
  "object-ownership": "OBJECT-OWNERSHIP-001",
  "payment-idempotency": "IDEMPOTENT-EFFECT-001",
  "legal-state-transitions": "LEGAL-TRANSITIONS-001",
};

async function measure(app, variant, index) {
  needDisk();
  const started = Date.now();
  const dir = join(work, `${app}-${variant.id}`);
  const report = join(work, `${app}-${variant.id}.json`);
  rmSync(report, { force: true });
  await materialize(app, variant.id, dir);
  await carry(app, dir);
  try {
    await withDatabase(`pruv_bench_${app}_${variant.id}`, async (database) => {
      const running = await stacks[app].start(dir, database, 3210 + index);
      try {
        const { stdout } = await sh(dir, running.env, pruv, "check", dir, "--actors", join(here, "actors.json"), "--report", report, ...running.args);
        writeFileSync(join(work, `${app}-${variant.id}.txt`), stdout);
      } finally {
        running.stop();
      }
    });
  } finally {
    if (!args.keep) rmSync(dir, { recursive: true, force: true });
  }
  return { ...score(variant, JSON.parse(readFileSync(report, "utf8"))), seconds: Math.round((Date.now() - started) / 1000) };
}

function score(variant, report) {
  const wanted = variant.violates ? LAW[variant.violates] : null;
  const checks = report.laws.flatMap((l) => l.checks.map((c) => ({ law: l.id, ...c })));
  const violated = checks.filter((c) => c.outcome === "violated");
  const hits = violated.filter((c) => c.law === wanted);
  const near = (lead) => {
    const [, file, line] = /^(.+?):(\d+) /.exec(lead) ?? [];
    return file === variant.bug?.file ? Math.abs(Number(line) - variant.bug.line) : Infinity;
  };
  const distance = Math.min(Infinity, ...hits.flatMap((c) => c.leads.map(near)));
  return {
    variant: variant.id,
    wanted,
    caught: wanted ? hits.length > 0 : null,
    false_alarms: violated.filter((c) => c.law !== wanted).map((c) => `${c.law} ${c.route}`),
    inconclusive: checks.filter((c) => c.outcome === "inconclusive").map((c) => `${c.law} ${c.check} ${c.route}: ${c.reason}`),
    held: checks.filter((c) => c.outcome === "held").length,
    total: checks.length,
    lines_from_bug: Number.isFinite(distance) ? distance : null,
    routes: `${report.coverage.routes_exercised}/${report.coverage.routes_found}`,
  };
}

const apps = args.app ? [args.app] : Object.keys(stacks);
const scores = {};
let failed = false;
for (const app of apps) {
  await base(app);
  const queue = labels.variants.filter((v) => v.app === app && (!args.variant || v.id === args.variant)).map((v, i) => [v, i]);
  const rows = [];
  await Promise.all(Array.from({ length: LANES[app] }, async () => {
    for (let next = queue.shift(); next; next = queue.shift()) {
      const [variant, i] = next;
      rows[i] = await measure(app, variant, i).catch((error) => ({ variant: variant.id, error: error.message }));
    }
  }));
  scores[app] = rows;
  console.log(`\n${app}`);
  for (const r of rows) {
    if (r.error) {
      failed = true;
      console.log(`  ${r.variant.padEnd(26)} DID NOT RUN: ${r.error.split("\n").slice(1).join("\n").slice(-700)}`);
      continue;
    }
    const verdict = r.wanted === null ? (r.false_alarms.length ? "FALSE ALARM" : "clean") : r.caught ? "caught" : "MISSED";
    failed ||= verdict === "MISSED" || r.false_alarms.length > 0;
    const where = r.lines_from_bug === null ? "" : `, lead ${r.lines_from_bug} lines from the label`;
    console.log(`  ${r.variant.padEnd(26)} ${verdict.padEnd(12)} ${r.held}/${r.total} held, routes ${r.routes}${where}, ${r.seconds}s`);
    for (const text of r.false_alarms) console.log(`      false alarm: ${text}`);
    for (const text of r.inconclusive) console.log(`      inconclusive: ${text}`);
  }
}
if (args.json) writeFileSync(args.json, JSON.stringify(scores, null, 2) + "\n");
process.exit(failed ? 1 : 0);
