//! What a proof may rest on. Each trap weakens a guard in a way that looks fine
//! at a glance, and the law it breaks must not come out as a theorem.
//!
//! These read the Lean file without running Lean. `bench/proofs.mjs` runs it.

mod common;

use common::*;
use std::collections::BTreeMap;

const FIELDWORK: &str = "bench/fieldwork";
const LANTERN: &str = "bench/lantern";
const CLINIC: &str = "tests/fixtures/clinic";

const SCOPE: &str = "app/Models/Concerns/BelongsToTeam.php";
const LIFECYCLE: &str = "app/Services/WorkOrderLifecycle.php";
const CLOSE: &str = "app/Actions/Holds/CloseHold.php";

/// The theorems of an app: name to `Always`, `Breaks`, `Once` or `Repeats`.
fn theorems(app: &Scratch) -> BTreeMap<String, String> {
    let dir = app.0.to_str().unwrap();
    pruv(&["prove", dir, "--write-only"]);
    let lean = std::fs::read_to_string(app.0.join("pruv-proof/App.lean")).unwrap();
    let said = lean.lines().filter_map(|l| l.strip_prefix("theorem ")?.split_once(" : "));
    said.filter(|(name, _)| !name.ends_with("_serves"))
        .map(|(name, what)| (name.to_string(), what.split(' ').next().unwrap().to_string()))
        .collect()
}

/// A copy of an app in which every state that ends a hold is final. The scan only
/// names the one that a route writes, and that one alone is never left.
fn strict(app: &str, name: &str) -> Scratch {
    let copy = Scratch::copy_of(app, name);
    if app == LANTERN {
        let mut binding = copy.scan();
        let hold = binding["resources"].as_array_mut().unwrap().iter_mut().find(|r| r["name"] == "Hold").unwrap();
        hold["status"]["final_states"] = serde_json::json!(["collected", "lapsed", "withdrawn"]);
        copy.write("pruv.json", &binding.to_string());
    }
    copy
}

/// Proves an app, weakens it, and returns what the theorem says before and after.
/// The binding is the one from before, as in a project that commits it.
fn weaken(app: &str, trap: &str, theorem: &str, edits: &[(&str, &str, &str)]) -> (String, String) {
    let copy = strict(app, &format!("trap-{trap}"));
    let of = |t: BTreeMap<String, String>| t.get(theorem).cloned().unwrap_or("open".into());
    let before = theorems(&copy);
    assert!(!before.is_empty());
    for (file, from, to) in edits {
        copy.replace(file, from, to);
    }
    (of(before), of(theorems(&copy)))
}

fn was_proved(app: &str, trap: &str, theorem: &str, edits: &[(&str, &str, &str)]) -> String {
    let (before, after) = weaken(app, trap, theorem, edits);
    assert!(["Always", "Once"].contains(&before.as_str()), "{trap}: {theorem} was {before} to begin with");
    after
}

#[test]
fn a_scope_counts_for_what_it_does() {
    let list = "get_api_v1_work_orders_tenant";
    let user = "auth()->user()->team_id);";
    let trap = |name: &str, from: &str, to: &str| was_proved(FIELDWORK, name, list, &[(SCOPE, from, to)]);
    assert_eq!(trap("scope-by-request", user, "request('team_id'));"), "open");
    assert_eq!(trap("scope-by-context", user, "app('tenant')->id);"), "open", "a person has to vouch for this one");
    assert_eq!(trap("scope-skips-role", "if (auth()->check())", "if (auth()->user()->role !== 'dispatcher')"), "open");
    assert_eq!(trap("scope-other-column", "qualifyColumn('team_id')", "qualifyColumn('region_id')"), "Breaks");
    assert_eq!(
        trap("scope-empty", "$query->where($query->qualifyColumn('team_id'), auth()->user()->team_id);", ""),
        "Breaks"
    );
    let skip = [("app/Http/Controllers/WorkOrderController.php", "WorkOrder::", "WorkOrder::withoutGlobalScopes()->")];
    assert_eq!(was_proved(FIELDWORK, "scope-skipped", list, &skip), "Breaks");
}

#[test]
fn a_filter_counts_if_its_value_is_the_users_own() {
    let list = "get_api_v2_donations_tenant";
    let file = "app/Http/Controllers/Api/DonationController.php";
    let mine = "Donation::query()->where('user_id', $request->user()->id)->latest";
    let trap = |name: &str, to: &str| was_proved(LANTERN, name, list, &[(file, mine, to)]);
    assert_eq!(trap("sent-id", "Donation::query()->where('user_id', $request->integer('user_id'))->latest"), "open");
    assert_eq!(
        trap("or-where", "Donation::query()->where('user_id', $request->user()->id)->orWhere('pence', 100)->latest"),
        "open"
    );
    assert_eq!(trap("not-mine", "Donation::query()->where('user_id', '!=', $request->user()->id)->latest"), "open");

    let patients = "app/(api)/api/patients/route.ts";
    let list = "get_api_patients_tenant";
    let own = "where: { practiceId: session.user.practiceId }";
    let trap = |name: &str, to: &str| was_proved(CLINIC, name, list, &[(patients, own, to)]);
    assert_eq!(
        trap("sent-practice", "where: { practiceId: new URL(_req.url).searchParams.get(\"practice\")! }"),
        "open"
    );
    assert_eq!(trap("or", "where: { OR: [{ practiceId: session.user.practiceId }, { bornOn: null }] }"), "open");
    assert_eq!(trap("not", "where: { practiceId: { not: session.user.practiceId } }"), "open");
    assert_eq!(trap("none", "where: {}"), "Breaks");
}

#[test]
fn an_owner_rule_counts_if_nobody_else_gets_past() {
    let delete = "delete_api_v1_work_orders_workorder_owner";
    let policy = "app/Policies/WorkOrderPolicy.php";
    let rule = "$workOrder->created_by === $user->id;";
    let trap = |name: &str, file: &str, from: &str, to: &str| was_proved(FIELDWORK, name, delete, &[(file, from, to)]);
    let weaker =
        format!("{rule} || $workOrder->team_id === $user->team_id;").replace(";  ||", " ||").replace("; ||", " ||");
    assert_eq!(trap("policy-or-team", policy, rule, &weaker), "open");
    let early =
        "if ($workOrder->priority === 'low') {\n            return true;\n        }\n\n        return $user->role";
    assert_eq!(trap("policy-early-yes", policy, "return $user->role", early), "open");
    assert_eq!(trap("policy-negated", policy, rule, "$workOrder->created_by !== $user->id;"), "open");

    let edit = "put_api_patients_patientid_owner";
    let trap = |name: &str, file: &str, from: &str, to: &str| was_proved(CLINIC, name, edit, &[(file, from, to)]);
    let route = "app/(api)/api/patients/[patientId]/route.ts";
    let ask = "if (!mayEditPatient(session.user, patient)) return Response.json({}, { status: 403 });";
    assert_eq!(trap("answer-ignored", route, ask, "const mine = mayEditPatient(session.user, patient);"), "open");
    assert_eq!(
        trap(
            "open-to-all",
            "lib/auth.ts",
            "patient.createdById === user.id",
            "patient.createdById === user.id || !patient.createdById"
        ),
        "open"
    );
    assert_eq!(trap("never-asked", route, ask, ""), "Breaks");
}

#[test]
fn a_lock_counts_if_it_holds_the_record_that_is_checked() {
    let withdraw = "delete_api_v2_holds_hold_final";
    let trap = |name: &str, from: &str, to: &str| was_proved(LANTERN, name, withdraw, &[(CLOSE, from, to)]);
    assert_eq!(trap("stale-record", "if ($locked->status", "if ($hold->status"), "open");
    assert_eq!(trap("no-transaction", "DB::transaction(function", "value(function"), "open");
    assert_eq!(
        trap(
            "only-sometimes",
            "$locked->status !== QueueStage::Waiting",
            "$locked->status !== QueueStage::Waiting && $hold->item_id > 9"
        ),
        "open"
    );
    assert_eq!(trap("shared", "lockForUpdate()", "sharedLock()"), "open");

    // The same in Next.js. Is `complete` atomic, and is it proved to respect a no-show?
    let body = "  const appointment = await db.appointment.findFirst({ where: { id, practiceId } });
  if (!appointment) return null;
  if (![\"CHECKED_IN\"].includes(appointment.status)) throw new Error(\"Not checked in\");
  return db.appointment.update({ where: { id: appointment.id }, data: { status: \"COMPLETED\" } });";
    let timing = |name: &str, with: &str| {
        let app = Scratch::copy_of(CLINIC, name);
        app.replace("lib/appointments.ts", body, with);
        let mut binding = app.scan();
        let appointment = binding["resources"].as_array_mut().unwrap().iter_mut().find(|r| r["name"] == "Appointment");
        appointment.unwrap()["status"]["final_states"] = serde_json::json!(["NO_SHOW"]);
        app.write("pruv.json", &binding.to_string());
        let proved = theorems(&app).get("post_api_appointments_id_complete_final").is_some_and(|t| t == "Always");
        let lean = std::fs::read_to_string(app.0.join("pruv-proof/App.lean")).unwrap();
        let route = lean.split("def post_api_appointments_id_complete : Route").nth(1).unwrap();
        (route.split("atomic := ").nth(1).unwrap().starts_with("true"), proved)
    };
    let step = |lock: &str, read: &str| {
        format!(
            "  return db.$transaction(async (tx) => {{\n{lock}{read}    if (appointment?.status !== \"CHECKED_IN\") throw new Error(\"no\");\n    return tx.appointment.update({{ where: {{ id }}, data: {{ status: \"COMPLETED\" }} }});\n  }});"
        )
    };
    let lock = "    await tx.$queryRaw`SELECT id FROM \"Appointment\" WHERE id = ${id} FOR UPDATE`;\n";
    let read = "    const appointment = await tx.appointment.findFirst({ where: { id, practiceId } });\n";
    assert_eq!(timing("next-locked", &step(lock, read)), (true, true));
    assert_eq!(timing("next-read-before-lock", &step(read, lock)), (false, false));
    assert_eq!(timing("next-other-table", &step(&lock.replace("Appointment", "Patient"), read)), (false, false));
    assert_eq!(timing("next-no-lock", &step("", read)), (false, false));
}

#[test]
fn a_condition_counts_for_the_states_it_names() {
    let start = "post_api_v1_work_orders_workorder_start_final";
    let check = "abort_unless($order->state === WorkOrderState::Draft, 409, 'Only a draft can start.');\n        $order->update(['state' => WorkOrderState::Active]);";
    let write =
        |ask: &str| format!("WorkOrder::whereKey($order->id)->{ask}->update(['state' => WorkOrderState::Active]);");
    let after = |name: &str, ask: &str| weaken(FIELDWORK, name, start, &[(LIFECYCLE, check, &write(ask))]).1;
    assert_eq!(after("in-write", "where('state', WorkOrderState::Draft)"), "Always");
    assert_eq!(after("in-write-list", "whereIn('state', [WorkOrderState::Draft])"), "Always");
    assert_eq!(after("all-but-one", "where('state', '!=', WorkOrderState::Void)"), "open");
    assert_eq!(after("either", "where('state', WorkOrderState::Draft)->orWhere('priority', 'high')"), "open");
    let group = "where(fn ($q) => $q->where('state', WorkOrderState::Draft)->orWhere('priority', 'high'))";
    assert_eq!(after("in-a-closure", group), "open");
    assert_eq!(after("a-final-one", "whereIn('state', [WorkOrderState::Draft, WorkOrderState::Done])"), "Breaks");
    assert_eq!(after("none", "where('priority', 'high')"), "Breaks");
}

#[test]
fn a_key_counts_if_it_is_the_requests_own_and_unique() {
    let charge = "post_api_v1_work_orders_workorder_charges_creates_law";
    let controller = "app/Http/Controllers/ChargeController.php";
    let stored = "['idempotency_key' => $key]";
    let trap = |name: &str, to: &str| was_proved(FIELDWORK, name, charge, &[(controller, stored, to)]);
    assert_eq!(trap("random-key", "['idempotency_key' => (string) \\Illuminate\\Support\\Str::uuid()]"), "open");
    assert_eq!(trap("other-value", "['idempotency_key' => $workOrder->id.microtime()]"), "open");

    // A later migration takes the index away.
    let app = Scratch::copy_of(FIELDWORK, "index-dropped");
    assert_eq!(theorems(&app)[charge], "Once");
    let down = "<?php\n\nreturn new class extends Migration\n{\n    public function up(): void\n    {\n        Schema::table('charges', function (Blueprint $table) {\n            $table->dropUnique(['team_id', 'idempotency_key']);\n        });\n    }\n};\n";
    app.write("database/migrations/2030_01_01_000000_drop.php", down);
    assert_eq!(theorems(&app)[charge], "Repeats");

    // The schema declares an index that no migration creates.
    let refund = "post_api_appointments_id_refunds_creates_law";
    let app = Scratch::copy_of(CLINIC, "index-not-migrated");
    assert_eq!(theorems(&app)[refund], "Once");
    app.write("prisma/migrations/1/migration.sql", "CREATE TABLE \"Refund\" (\"id\" TEXT NOT NULL);");
    assert_eq!(theorems(&app)[refund], "Repeats");
    app.write("prisma/migrations/2/migration.sql", "CREATE UNIQUE INDEX \"k\" ON \"Refund\"(\"idempotencyKey\");");
    assert_eq!(theorems(&app)[refund], "Once");
}

#[test]
fn a_guard_counts_if_it_always_runs() {
    let hold = "app/Http/Controllers/Api/HoldController.php";
    let mine = "abort_unless($hold->user_id === $request->user()->id, 404);";
    let trap = |name: &str, to: &str| was_proved(LANTERN, name, "delete_api_v2_holds_hold_tenant", &[(hold, mine, to)]);
    assert_eq!(
        trap("guard-in-if", &format!("if ($request->has('strict')) {{\n            {mine}\n        }}")),
        "open"
    );
    assert_eq!(
        trap(
            "guard-in-loop",
            &format!("foreach ($request->input('ids', []) as $id) {{\n            {mine}\n        }}")
        ),
        "open"
    );
    assert_eq!(
        trap(
            "guard-in-when",
            &format!(
                "$request->whenHas('strict', fn () => 1)->when($request->strict, function () use ($hold, $request) {{ {mine} }});"
            )
        ),
        "open"
    );
    assert_eq!(trap("guard-kept", &format!("{mine}\n        logger('withdrawn');")), "Always");

    // The same for a state, where not even a role may skip it.
    let withdraw = "delete_api_v2_holds_hold_final";
    let check = "if ($locked->status !== QueueStage::Waiting) {\n                return false;\n            }";
    let inside = |ask: &str| format!("if ({ask}) {{\n                {check}\n            }}");
    let trap = |name: &str, ask: &str| was_proved(LANTERN, name, withdraw, &[(CLOSE, check, &inside(ask))]);
    assert_eq!(trap("state-in-if", "request()->has('strict')"), "open");
    assert_eq!(trap("state-by-role", "auth()->user()->role !== 'librarian'"), "open");
}

#[test]
fn a_user_counts_if_it_comes_from_signing_in() {
    let donations = "app/Http/Controllers/Api/DonationController.php";
    let list = "return ['data' => Donation::query()->where('user_id', $request->user()->id)";
    let by = |user: &str| {
        format!("$user = {user};\n\n        return ['data' => Donation::query()->where('user_id', $user->id)")
    };
    let trap = |name: &str, user: &str| {
        was_proved(LANTERN, name, "get_api_v2_donations_tenant", &[(donations, list, &by(user))])
    };
    assert_eq!(trap("picked-user", "$this->pick($request)"), "open");
    assert_eq!(trap("found-user", "User::query()->findOrFail($request->integer('user'))"), "open");
    assert_eq!(trap("signed-in-user", "$request->user()"), "Always");

    let patients = "app/(api)/api/patients/route.ts";
    let list = "Response.json(await db.patient.findMany({ where: { practiceId: session.user.practiceId } })));";
    let by = |user: &str| {
        format!(
            "{{\n  const user = await {user};\n  return Response.json(await db.patient.findMany({{ where: {{ practiceId: user.practiceId }} }}));\n}});"
        )
    };
    let trap =
        |name: &str, user: &str| was_proved(CLINIC, name, "get_api_patients_tenant", &[(patients, list, &by(user))]);
    assert_eq!(
        trap("next-found-user", "db.staff.findFirst({ where: { email: _req.headers.get(\"x-email\") } })"),
        "open"
    );
    assert_eq!(trap("next-session-user", "db.staff.findUnique({ where: { id: session.user.id } })"), "Always");
}

/// Calling a sound route broken is the smaller mistake, but still one.
#[test]
fn a_guard_of_another_shape_is_not_called_missing() {
    let read = "get_api_patients_patientid_tenant";
    let route = "app/(api)/api/patients/[patientId]/route.ts";
    let head = "async (_req, { params }) => {\n  const { patientId } = await params;\n  const patient = await db.patient.findUnique({ where: { id: patientId } });";
    let with = |then: &str| head.replace("{ params }", "{ params, session }") + then;
    let after = |name: &str, then: &str| weaken(CLINIC, name, read, &[(route, head, &with(then))]);
    let refuse = "return Response.json({}, { status: 404 });";
    let compared =
        after("compared-later", &format!("\n  if (patient?.practiceId !== session.user.practiceId) {refuse}"));
    assert_eq!(compared, ("Breaks".into(), "Always".into()));
    assert_eq!(after("asks-a-package", &format!("\n  if (!canRead(session.user, patient)) {refuse}")).1, "open");
    assert_eq!(
        after(
            "compared-with-input",
            &format!("\n  if (patient?.practiceId !== _req.headers.get(\"practice\")) {refuse}")
        )
        .1,
        "Breaks"
    );

    let scope = (SCOPE, "$query->where($query->qualifyColumn('team_id'), auth()->user()->team_id);", "");
    let show = "app/Http/Controllers/WorkOrderController.php";
    let text = std::fs::read_to_string(here(FIELDWORK).join(show)).unwrap();
    let begin = text.split("function show(").nth(1).unwrap().split("{\n").next().unwrap();
    let begin = format!("function show({begin}{{\n");
    let after = |name: &str, line: &str| {
        let to = format!("{begin}        {line}\n");
        weaken(FIELDWORK, name, "get_api_v1_work_orders_workorder_tenant", &[scope, (show, &begin, &to)]).1
    };
    assert_eq!(after("team-compared", "abort_if($workOrder->team_id !== auth()->user()->team_id, 404);"), "Always");
    assert_eq!(after("team-is", "abort_unless($workOrder->team->is(auth()->user()->team), 404);"), "Always");
    assert_eq!(after("package-rule", "abort_unless(auth()->user()->ownsThrough($workOrder), 404);"), "open");
    assert_eq!(after("nothing", "logger('shown');"), "Breaks");

    // A middleware of the app that looks at the record of the route, and one that does not.
    let member = "app/Http/Middleware/RequireCurrentMembership.php";
    let jobs = "app/Http/Controllers/Api/CopyOrderController.php";
    let show =
        "public function show(Request $request, CopyJob $job)\n    {\n        $this->assertMine($request, $job);\n";
    let unguarded = (jobs, show, "public function show(Request $request, CopyJob $job)\n    {\n");
    let of =
        |name: &str, edits: &[(&str, &str, &str)]| weaken(LANTERN, name, "get_api_v2_desk_orders_job_tenant", edits).1;
    assert_eq!(of("other-middleware", &[unguarded]), "Breaks");
    let asks = (
        "abort_if(",
        "abort_unless($request->route('job')?->user_id === $request->user()->id, 404);\n        abort_if(",
    );
    assert_eq!(of("own-middleware", &[unguarded, (member, asks.0, asks.1)]), "open");
}

#[test]
fn a_person_can_vouch_for_what_the_scan_cannot_see() {
    let list = "get_api_v1_work_orders_tenant";
    let app = Scratch::copy_of(FIELDWORK, "vouched");
    app.replace(SCOPE, "auth()->user()->team_id);", "app('tenant')->id);");
    assert!(!theorems(&app).contains_key(list));
    let handler = "\"handler\": \"WorkOrderController::index\",";
    app.replace(
        "pruv.json",
        handler,
        &format!("{handler} \"vouch\": {{ \"tenant\": \"set from the token in middleware\" }},"),
    );
    assert_eq!(theorems(&app)[list], "Always");
    let lean = std::fs::read_to_string(app.0.join("pruv-proof/App.lean")).unwrap();
    assert!(lean.contains("vouched for in the binding, not seen by the scan: set from the token in middleware"));
}

/// A check stops what it stops: the rest of its own function, or the request.
#[test]
fn a_check_counts_for_the_write_it_stops() {
    let withdraw = "delete_api_v2_holds_hold_final";
    let check = "if ($locked->status !== QueueStage::Waiting) {\n                return false;\n            }";
    let write = "$locked->update(['status' => $as]);";
    let end = "            return true;\n        });\n    }\n";
    let whole = format!("{check}\n\n            {write}");
    let with = |name: &str, body: &str, methods: &str| {
        let more = format!("{end}\n    {methods}\n");
        let edits = [(CLOSE, whole.as_str(), body), (CLOSE, end, more.as_str())];
        was_proved(LANTERN, name, withdraw, &edits)
    };
    let guard = |leave: &str| {
        format!(
            "private function mustWait(Hold $hold): void\n    {{\n        if ($hold->status !== QueueStage::Waiting) {{\n            {leave}\n        }}\n    }}"
        )
    };
    let asks = format!("$this->mustWait($locked);\n            {write}");
    assert_eq!(with("helper-throws", &asks, &guard("abort(409);")), "Always");
    assert_eq!(with("helper-returns", &asks, &guard("return;")), "open");

    let close = "private function close(Hold $hold, QueueStage $as): void\n    {\n        $hold->update(['status' => $as]);\n    }";
    let inner = format!(
        "if (request()->has('strict')) {{\n                {check}\n                $this->close($locked, $as);\n            }}"
    );
    assert_eq!(with("helper-twice", &format!("{inner}\n            $this->close($locked, $as);"), close), "open");
    assert_eq!(with("helper-once", &format!("{check}\n            $this->close($locked, $as);"), close), "Always");

    assert_eq!(with("too-late", &format!("{write}\n            {check}"), ""), "open");
    let caught = format!(
        "try {{\n                abort_if($locked->status !== QueueStage::Waiting, 409);\n            }} catch (\\Throwable) {{\n            }}\n            {write}"
    );
    assert_eq!(with("caught", &caught, ""), "open");
    let in_closure =
        format!("value(function () use ($locked) {{\n                {check}\n            }});\n            {write}");
    assert_eq!(with("closure-returns", &in_closure, ""), "open");
    let other = format!(
        "{check}\n            $next = Hold::query()->where('item_id', $locked->item_id)->latest('id')->firstOrFail();\n            $next->update(['status' => $as]);"
    );
    assert_eq!(with("other-record", &other, ""), "open");
    let chained =
        format!("{check}\n            Hold::query()->where('item_id', $locked->item_id)->update(['status' => $as]);");
    assert_eq!(with("other-rows", &chained, ""), "open");
}

/// The same for the user a record belongs to.
#[test]
fn a_rule_counts_if_it_ends_the_request_in_time() {
    let hold = "app/Http/Controllers/Api/HoldController.php";
    let mine = "abort_unless($hold->user_id === $request->user()->id, 404);";
    let end = "        return ['data' => $hold->refresh()];\n    }\n";
    let trap = |name: &str, to: &str, methods: &str| {
        let more = format!("{end}\n    {methods}\n");
        let edits = [(hold, mine, to), (hold, end, more.as_str())];
        was_proved(LANTERN, name, "delete_api_v2_holds_hold_tenant", &edits)
    };
    let helper = |body: &str| format!("private function mine($request, Hold $hold)\n    {{\n        {body}\n    }}");
    let differs = "$hold->user_id !== $request->user()->id";
    let quiet = helper(&format!("if ({differs}) {{\n            return;\n        }}"));
    let loud = helper(&format!("if ({differs}) {{\n            abort(404);\n        }}"));
    let answer = helper("return $hold->user_id === $request->user()->id;");
    assert_eq!(trap("mine-throws", "$this->mine($request, $hold);", &loud), "Always");
    assert_eq!(trap("mine-returns", "$this->mine($request, $hold);", &quiet), "open");
    assert_eq!(trap("mine-asked", "abort_unless($this->mine($request, $hold), 404);", &answer), "Always");
    let either = "abort_unless($this->mine($request, $hold) || $request->has('code'), 404);";
    assert_eq!(trap("mine-or-code", either, &answer), "open");
    assert_eq!(trap("mine-caught", &format!("try {{ {mine} }} catch (\\Throwable) {{ }}"), ""), "open");
    assert_eq!(trap("mine-too-late", &format!("$hold->delete();\n        {mine}"), ""), "open");
    let acts = format!("if ({differs}) {{\n            $hold->delete();\n            abort(404);\n        }}");
    assert_eq!(trap("mine-acts-first", &acts, ""), "open");
    let early =
        format!("if ($request->has('peek')) {{\n            return ['data' => $hold];\n        }}\n        {mine}");
    assert_eq!(trap("mine-answered", &early, ""), "open");
    let refuses = format!(
        "if ($request->has('peek')) {{\n            return response()->json([], 410);\n        }}\n        {mine}"
    );
    assert_eq!(trap("mine-refused-before", &refuses, ""), "Always");
    let other = "$other = Hold::query()->findOrFail($request->integer('other'));\n        abort_unless($other->user_id === $request->user()->id, 404);";
    assert_eq!(trap("other-is-mine", other, ""), "open");
    assert_eq!(trap("both-are-mine", &format!("{other}\n        {mine}"), ""), "Always");
    let cached = format!("cache()->remember('k', 60, function () use ($hold, $request) {{ {mine} return 1; }});");
    assert_eq!(trap("mine-cached", &cached, ""), "open");

    let edit = "put_api_patients_patientid_owner";
    let route = "app/(api)/api/patients/[patientId]/route.ts";
    let ask = "if (!mayEditPatient(session.user, patient)) return Response.json({}, { status: 403 });";
    let trap = |name: &str, to: &str| was_proved(CLINIC, name, edit, &[(route, ask, to)]);
    assert_eq!(
        trap("next-caught", "try { if (!mayEditPatient(session.user, patient)) throw new Error(\"no\"); } catch {}"),
        "open"
    );
    let write = "await db.patient.update({ where: { id: patient.id }, data: await req.json() });";
    assert_eq!(trap("next-too-late", &format!("{write}\n  {ask}")), "open");
    assert_eq!(
        trap("next-answered", &format!("if (req.headers.get(\"peek\")) return Response.json(patient);\n  {ask}")),
        "open"
    );
    assert_eq!(
        trap(
            "next-or",
            "if (!mayEditPatient(session.user, patient) && !req.headers.get(\"code\")) return Response.json({}, { status: 403 });"
        ),
        "open"
    );
}

/// The traps of `a_check_counts_for_the_write_it_stops`, in TypeScript.
#[test]
fn a_check_counts_for_the_write_it_stops_in_typescript() {
    let body = "  const appointment = await db.appointment.findFirst({ where: { id, practiceId } });
  if (!appointment) return null;
  if (![\"CHECKED_IN\"].includes(appointment.status)) throw new Error(\"Not checked in\");
  return db.appointment.update({ where: { id: appointment.id }, data: { status: \"COMPLETED\" } });";
    let says = |name: &str, steps: &str, helpers: &str| {
        let app = Scratch::copy_of(CLINIC, &format!("trap-{name}"));
        let lock = "    await tx.$queryRaw`SELECT id FROM \"Appointment\" WHERE id = ${id} FOR UPDATE`;\n    const appointment = await tx.appointment.findFirst({ where: { id, practiceId } });\n    if (!appointment) return null;\n";
        app.replace(
            "lib/appointments.ts",
            body,
            &format!("  return db.$transaction(async (tx) => {{\n{lock}{steps}\n  }});"),
        );
        let file = std::fs::read_to_string(app.0.join("lib/appointments.ts")).unwrap();
        app.write("lib/appointments.ts", &format!("{file}\n{helpers}\n"));
        let mut binding = app.scan();
        let appointment = binding["resources"].as_array_mut().unwrap().iter_mut().find(|r| r["name"] == "Appointment");
        appointment.unwrap()["status"]["final_states"] = serde_json::json!(["NO_SHOW"]);
        app.write("pruv.json", &binding.to_string());
        theorems(&app).get("post_api_appointments_id_complete_final").cloned().unwrap_or("open".into())
    };
    let check = "if (appointment.status !== \"CHECKED_IN\") throw new Error(\"no\");";
    let write = "return tx.appointment.update({ where: { id }, data: { status: \"COMPLETED\" } });";
    assert_eq!(says("ts-plain", &format!("{check}\n{write}"), ""), "Always");
    let helper = |leave: &str| {
        format!("function mustBeIn(appointment: any) {{\n  if (appointment.status !== \"CHECKED_IN\") {leave}\n}}")
    };
    let asks = format!("mustBeIn(appointment);\n{write}");
    assert_eq!(says("ts-helper-throws", &asks, &helper("throw new Error(\"no\");")), "Always");
    assert_eq!(says("ts-helper-returns", &asks, &helper("return;")), "open");
    let close = "async function close(tx: any, id: string) {\n  await tx.appointment.update({ where: { id }, data: { status: \"COMPLETED\" } });\n}";
    assert_eq!(says("ts-helper-once", &format!("{check}\nawait close(tx, id);"), close), "Always");
    assert_eq!(
        says(
            "ts-helper-twice",
            &format!("if (practiceId) {{ {check}\nawait close(tx, id); }}\nawait close(tx, id);"),
            close
        ),
        "open"
    );
    let first = "await tx.appointment.update({ where: { id }, data: { status: \"COMPLETED\" } });";
    assert_eq!(says("ts-too-late", &format!("{first}\n{check}"), ""), "open");
    assert_eq!(says("ts-caught", &format!("try {{ {check} }} catch {{}}\n{write}"), ""), "open");
    assert_eq!(
        says(
            "ts-acts-first",
            &format!("if (appointment.status !== \"CHECKED_IN\") {{ {first} throw new Error(\"no\"); }}\n{write}"),
            ""
        ),
        "open"
    );
    let next = "const next = await tx.appointment.findFirst({ where: { practiceId } });\nreturn tx.appointment.update({ where: { id: next!.id }, data: { status: \"COMPLETED\" } });";
    assert_eq!(says("ts-other-record", &format!("{check}\n{next}"), ""), "open");
    let many = "return tx.appointment.updateMany({ where: { practiceId }, data: { status: \"COMPLETED\" } });";
    assert_eq!(says("ts-other-rows", &format!("{check}\n{many}"), ""), "open");
}

/// A link that changes a record is held to the same law as a button that does.
#[test]
fn a_get_route_that_writes_a_status_is_not_skipped() {
    let routes = "routes/api.php";
    let holds = "Route::apiResource('holds', HoldController::class)->only(['index', 'store', 'destroy']);";
    let link = format!("{holds}\n        Route::get('holds/{{hold}}/withdraw', [HoldController::class, 'destroy']);");
    let law = "get_api_v2_holds_hold_withdraw_final";
    let weak = ("!== QueueStage::Waiting", "=== QueueStage::Collected");
    let with = |name: &str, edits: &[(&str, &str, &str)]| {
        let app = strict(LANTERN, name);
        for (file, from, to) in edits {
            app.replace(file, from, to);
        }
        theorems(&app).get(law).cloned().unwrap_or("open".into())
    };
    assert_eq!(with("get-writes", &[(routes, holds, &link)]), "Always");
    assert_eq!(with("get-writes-weak", &[(routes, holds, &link), (CLOSE, weak.0, weak.1)]), "Breaks");
}

/// A guard on a related record may be enough or not. That is not for the scan to say.
#[test]
fn a_check_of_another_record_is_neither_proof_nor_absence() {
    let withdraw = "delete_api_v2_holds_hold_final";
    let lock = "$locked = Hold::query()->whereKey($hold->id)->lockForUpdate()->firstOrFail();";
    let check = "if ($locked->status !== QueueStage::Waiting) {";
    let job = "$job = \\App\\Models\\CopyJob::query()->where('item_id', $hold->item_id)->lockForUpdate()->firstOrFail();\n            $locked = $hold;";
    let asks = "if ($job->status !== \\App\\Enums\\PrintStage::Queued) {";
    assert_eq!(was_proved(LANTERN, "asks-a-job", withdraw, &[(CLOSE, lock, job), (CLOSE, check, asks)]), "open");
    assert_eq!(
        was_proved(LANTERN, "asks-nothing", withdraw, &[(CLOSE, check, "if ($hold->item_id === 0) {")]),
        "Breaks"
    );
}
