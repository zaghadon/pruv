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
import { base, carry, clone, here, materialize, needDisk, pruv, sh, skeleton, stacks, withDatabase, work } from "./lib.mjs";

const T = "TENANT-ISOLATION-001", O = "OBJECT-OWNERSHIP-001", I = "IDEMPOTENT-EFFECT-001", L = "LEGAL-TRANSITIONS-001";
const ORG = "where('organization_id', $request->user()->organization_id)";
const PHP = "app/Http/Controllers/";

// Each mutant: what it breaks, [file, from, to] edits, and the checks that must fail.
const laravel = [
  ["project list without tenant", [[`${PHP}ProjectController.php`, `Project::${ORG}\n            ->orderBy`, "Project::query()\n            ->orderBy"]], [`${T}/foreign-list GET /api/projects`]],
  ["invoice list without tenant", [[`${PHP}InvoiceController.php`, `Invoice::${ORG}\n            ->orderBy`, "Invoice::query()\n            ->orderBy"]], [`${T}/foreign-list GET /api/invoices`]],
  ["project lookup without tenant", [[`${PHP}ProjectController.php`, `Project::${ORG}->findOrFail($id);\n\n        return`, "Project::findOrFail($id);\n\n        return"]], [`${T}/foreign-read GET /api/projects/{id}`]],
  ["payment list without tenant", [
    [`${PHP}PaymentController.php`, `Invoice::${ORG}->findOrFail($id);`, "Invoice::findOrFail($id);"],
    [`${PHP}PaymentController.php`, `Payment::${ORG}\n            ->where('invoice_id'`, "Payment::query()\n            ->where('invoice_id'"],
  ], [`${T}/foreign-read GET /api/invoices/{id}/payments`]],
  ["invoice for a foreign project", [[`${PHP}InvoiceController.php`, `Project::${ORG}\n            ->find(`, "Project::query()\n            ->find("]], [`${T}/foreign-reference POST /api/invoices (project_id)`]],
  ["pay without tenant", [[`${PHP}PaymentController.php`, "Invoice::where('organization_id', $user->organization_id)\n                    ->lockForUpdate", "Invoice::query()\n                    ->lockForUpdate"]], [`${T}/foreign-write POST /api/invoices/{id}/pay`]],
  ["cancel without tenant or policy", [
    [`${PHP}InvoiceController.php`, `Invoice::${ORG}\n                ->lockForUpdate`, "Invoice::query()\n                ->lockForUpdate"],
    [`${PHP}InvoiceController.php`, "Gate::authorize('cancel', $invoice);", ""],
  ], [`${T}/foreign-write POST /api/invoices/{id}/cancel`]],
  ["delete without policy", [[`${PHP}ProjectController.php`, "Gate::authorize('delete', $project);", ""]], [`${O}/non-owner-write DELETE /api/projects/{id}`]],
  ["cancel in any state", [
    [`${PHP}InvoiceController.php`, "$invoice->status !== Invoice::STATUS_OPEN", "false"],
    [`${PHP}InvoiceController.php`, "$invoice->paid_cents > 0", "false"],
  ], [`${L}/leave-final-state POST /api/invoices/{id}/cancel (on paid Invoice)`]],
];

const TS = "src/app/api/";
const WHERE = "where: { id, organizationId: user.organizationId },";
const next = [
  ["six guards and the payment lock at once", [
    [`${TS}invoices/route.ts`, "where: { organizationId: user.organizationId },", ""],
    [`${TS}invoices/route.ts`, "where: { id: body.project_id, organizationId: user.organizationId },", "where: { id: body.project_id },"],
    [`${TS}projects/[id]/route.ts`, WHERE, "where: { id },"],
    [`${TS}projects/[id]/route.ts`, "if (!canModifyProject(user, project)) return forbidden();\n\n  const invoices", "\n  const invoices"],
    [`${TS}invoices/[id]/payments/route.ts`, WHERE, "where: { id },"],
    [`${TS}invoices/[id]/payments/route.ts`, "where: { invoiceId: invoice.id, organizationId: user.organizationId },", "where: { invoiceId: invoice.id },"],
    [`${TS}invoices/[id]/cancel/route.ts`, 'if (invoice.status !== "open") {', 'if (invoice.status === "none") {'],
    [`${TS}invoices/[id]/cancel/route.ts`, "if (invoice.paidCents > 0) {", "if (invoice.paidCents < 0) {"],
    // Check-then-act: a retry is recognised, unless it arrives while the first request is still running.
    [`${TS}invoices/[id]/pay/route.ts`, "        FOR UPDATE`;", "`;"],
    ["prisma/migrations/*", 'CREATE UNIQUE INDEX "payments_organization_id_idempotency_key_key"', 'CREATE INDEX "payments_organization_id_idempotency_key_key"'],
    [`${TS}invoices/[id]/pay/route.ts`, "tx.payment.findUnique({\n        where: {\n          organizationId_idempotencyKey: {\n            organizationId: user.organizationId,\n            idempotencyKey: key,\n          },\n        },", "tx.payment.findFirst({\n        where: { organizationId: user.organizationId, idempotencyKey: key },"],
  ], [
    `${T}/foreign-list GET /api/invoices`,
    `${T}/foreign-reference POST /api/invoices (project_id)`,
    `${T}/foreign-read GET /api/projects/{id}`,
    `${O}/non-owner-write DELETE /api/projects/{id}`,
    `${T}/foreign-read GET /api/invoices/{id}/payments`,
    `${L}/leave-final-state POST /api/invoices/{id}/cancel (on paid Invoice)`,
    `${I}/concurrent-retry POST /api/invoices/{id}/pay`,
  ]],
];

const V1 = "/api/v1/work-orders/{workOrder}";
const fieldwork = [
  ["no team scope", [["app/Models/Concerns/BelongsToTeam.php", "$query->where($query->qualifyColumn('team_id'), auth()->user()->team_id);", ""]], [
    `${T}/foreign-list GET /api/v1/work-orders`, `${T}/foreign-list GET /api/v1/charges`, `${T}/foreign-read GET ${V1}`, `${T}/foreign-read GET ${V1}/notes`,
    `${T}/foreign-write POST ${V1}/notes`, `${T}/foreign-write POST ${V1}/start`, `${T}/foreign-write POST ${V1}/finish`,
    `${T}/foreign-write POST ${V1}/void`, `${T}/foreign-write POST ${V1}/charges`, `${T}/foreign-write PATCH ${V1}`, `${T}/foreign-write DELETE ${V1}`,
  ]],
  ["update without policy", [["app/Http/Requests/UpdateWorkOrderRequest.php", "$this->user()->can('update', $this->route('workOrder'))", "true"]], [`${O}/non-owner-write PATCH ${V1}`]],
  ["void a finished order", [["app/Services/WorkOrderLifecycle.php", "abort_unless(in_array($order->state, [WorkOrderState::Draft, WorkOrderState::Active], true), 409, 'Too late to void.');", ""]], [`${L}/leave-final-state POST ${V1}/void (on done WorkOrder)`]],
  ["charge twice", [["app/Http/Controllers/ChargeController.php", "$request->header('Idempotency-Key')", "(string) \\Illuminate\\Support\\Str::uuid()"]], [`${I}/sequential-retry POST ${V1}/charges`]],
];

const API = "app/Http/Controllers/Api/";
const JOB = "/api/v2/desk/orders/{job}";
const MINE = "        $this->assertMine($request, $job);\n";
const without = (method, args) => [`${API}CopyOrderController.php`, `public function ${method}(${args})\n    {\n${MINE}`, `public function ${method}(${args})\n    {\n`];
// These run with the binding of the unchanged app, as in a project that keeps
// pruv.json under version control. A cold scan of the broken app is a different
// question: tests/scan.rs covers it.
const lantern = [
  ["everyone's holds in the list", [[`${API}HoldController.php`, "$request->user()->holds()", "Hold::query()"]], [`${T}/foreign-list GET /api/v2/holds`]],
  // This route asks for a web session, while the users sign in with a token.
  ["everyone's holds in the export", [["routes/account.php", "$request->user()->holds()", "\\App\\Models\\Hold::query()"]], [`${T}/foreign-list GET /account/export`]],
  // A web form that answers with a redirect.
  ["renew someone else's hold", [["app/Http/Controllers/RenewHoldController.php", "abort_unless($hold->user_id === $request->user()->id, 403);", ""]], [`${T}/foreign-write POST /my/holds/{hold}/renew`]],
  ["withdraw someone else's hold", [[`${API}HoldController.php`, "abort_unless($hold->user_id === $request->user()->id, 404);", ""]], [`${T}/foreign-write DELETE /api/v2/holds/{hold}`]],
  ["read someone else's job", [without("show", "Request $request, CopyJob $job")], [`${T}/foreign-read GET ${JOB}`]],
  ["release someone else's job", [without("update", "Request $request, CopyJob $job, ReleaseCopies $releaseCopies")], [`${T}/foreign-write PATCH ${JOB}`]],
  ["drop someone else's job", [without("destroy", "Request $request, CopyJob $job")], [`${T}/foreign-write DELETE ${JOB}`]],
  ["everyone's invitations", [[`${API}InvitationController.php`, "Invitation::query()->where('user_id', $request->user()->id)->latest", "Invitation::query()->latest"]], [`${T}/foreign-list GET /api/v2/invitations`]],
  ["release a dropped job", [["app/Actions/Copies/ReleaseCopies.php", "$job->status !== PrintStage::Queued", "false"]], [`${L}/leave-final-state PATCH ${JOB} (on dropped CopyJob)`]],
  ["invite twice", [[`${API}InvitationController.php`, '"invite:{$member->id}:{$key}"', "(string) \\Illuminate\\Support\\Str::uuid()"]], [`${I}/sequential-retry POST /api/v2/invitations`]],
  // The key is an optional UUID in the body.
  ["donate twice", [["database/migrations/2026_03_01_000001_create_lantern_tables.php", "$table->unique(['user_id', 'idempotency_key']);", ""]], [`${I}/sequential-retry POST /api/v2/donations`]],
  ["everyone's donations", [[`${API}DonationController.php`, "Donation::query()->where('user_id', $request->user()->id)->latest", "Donation::query()->latest"]], [`${T}/foreign-list GET /api/v2/donations`]],
  // No fault in the code: the route has no key, and the binding now says it must not repeat.
  ["a hold declared as not repeatable", [["pruv.json", '"handler": "HoldController::store",', '"handler": "HoldController::store", "must_not_repeat": true,']], [`${I}/sequential-retry POST /api/v2/holds`]],
];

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
const mutants = { laravel, next, fieldwork, lantern }[which];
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
