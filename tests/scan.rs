//! Scans apps whose idioms differ from the benchmark's, and pins what the
//! binding and the plan must contain. Many of the cases below once led to a
//! false statement, or to silence.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

fn pruv(args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_pruv")).args(args).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

fn here(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(path)
}

fn scan(path: &str) -> Value {
    serde_json::from_str(&pruv(&["scan", here(path).to_str().unwrap(), "-o", "-"])).unwrap()
}

fn resource<'v>(binding: &'v Value, name: &str) -> &'v Value {
    binding["resources"].as_array().unwrap().iter().find(|r| r["name"] == name).unwrap()
}

fn route<'v>(binding: &'v Value, method: &str, path: &str) -> &'v Value {
    let routes = binding["routes"].as_array().unwrap();
    routes
        .iter()
        .find(|r| r["method"] == method && r["path"] == path)
        .unwrap_or_else(|| panic!("no route {method} {path}"))
}

/// An app in a temporary folder that is removed afterwards.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("pruv-test-{}-{}", std::process::id(), name.replace('/', "-")));
        let _ = std::fs::remove_dir_all(&dir);
        Scratch(dir)
    }

    fn copy_of(app: &str, name: &str) -> Scratch {
        let scratch = Scratch::new(name);
        for file in
            walkdir::WalkDir::new(here(app)).into_iter().filter_map(|e| e.ok()).filter(|e| e.file_type().is_file())
        {
            scratch.write(
                file.path().strip_prefix(here(app)).unwrap().to_str().unwrap(),
                &std::fs::read_to_string(file.path()).unwrap(),
            );
        }
        scratch
    }

    fn write(&self, file: &str, text: &str) {
        let to = self.0.join(file);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::write(to, text).unwrap();
    }

    fn replace(&self, file: &str, from: &str, to: &str) {
        let text = std::fs::read_to_string(self.0.join(file)).unwrap();
        assert!(text.contains(from), "{file} has no {from}");
        self.write(file, &text.replacen(from, to, 1));
    }

    fn scan(&self) -> Value {
        serde_json::from_str(&pruv(&["scan", self.0.to_str().unwrap(), "-o", "-"])).unwrap()
    }
}

/// Compiles a copy of an app. Returns the ids of its checks, and what was printed.
fn checks(app: &str, actors: &str) -> (Vec<String>, String) {
    compile(&Scratch::copy_of(app, &format!("{app}-checks")), actors)
}

fn compile(app: &Scratch, actors: &str) -> (Vec<String>, String) {
    let copy = &app.0;
    app.write("pruv.actors.json", actors);
    let printed = pruv(&["compile", copy.to_str().unwrap()]);
    let mut ids = vec![];
    for dir in ["pruv", "tests/Pruv"] {
        for file in std::fs::read_dir(copy.join(dir)).into_iter().flatten().filter_map(|e| e.ok()) {
            for line in std::fs::read_to_string(file.path()).unwrap().lines() {
                let line = line.trim();
                if let Some(id) = line.strip_prefix("\"id\": \"").or(line.strip_prefix("'id' => '"))
                    && id.contains("-001/")
                {
                    ids.push(id.trim_end_matches([',', '"', '\'']).to_string());
                }
            }
        }
    }
    ids.sort();
    (ids, printed)
}

const ACTORS: &str = r#"{"actors": [
  {"alias": "a1", "tenant": "a", "role": "owner", "identifier": "a1@a.test", "password": "x"},
  {"alias": "a2", "tenant": "a", "role": "clinician", "identifier": "a2@a.test", "password": "x"},
  {"alias": "b1", "tenant": "b", "role": "owner", "identifier": "b1@b.test", "password": "x"}
]}"#;

#[test]
fn reads_a_next_app_with_wrapped_handlers_and_zod() {
    let b = scan("tests/fixtures/clinic");
    assert_eq!(b["tenant"]["key"], "practice_id");
    assert_eq!(b["principal"]["model"], "Staff");
    assert_eq!(b["principal"]["privileged_roles"], serde_json::json!(["manager", "owner"]));
    assert_eq!(b["login"]["path"], "/api/session");
    assert_eq!(resource(&b, "Patient")["ownership"]["restricts_changes"], true);
    assert_eq!(resource(&b, "Appointment")["status"]["final_states"], serde_json::json!(["COMPLETED"]));

    let read = route(&b, "GET", "/api/patients/{patientId}");
    assert_eq!(read["params"][0]["resource"], "Patient");
    assert_eq!(read["queries"][0]["names_tenant"], false, "this lookup has no tenant predicate");
    let update = route(&b, "PUT", "/api/patients/{patientId}");
    assert_eq!(update["queries"][0]["names_tenant"], true, "the predicate sits inside AND");
    assert!(update["queries"][1].get("names_tenant").is_none(), "an update of a loaded record is not a lookup");
    assert_eq!(update["body"][0]["name"], "fullName");
    assert_eq!(route(&b, "POST", "/api/appointments/{id}/refunds")["creates"][0], "Refund");
    assert!(b["questions"].to_string().contains("server actions"), "what is not checked has to be said");
}

#[test]
fn plans_checks_for_the_next_app() {
    let (ids, printed) = checks("tests/fixtures/clinic", ACTORS);
    assert_eq!(
        ids,
        [
            "IDEMPOTENT-EFFECT-001/sequential-retry POST /api/appointments/{id}/refunds",
            "OBJECT-OWNERSHIP-001/non-owner-write PUT /api/patients/{patientId}",
            "TENANT-ISOLATION-001/foreign-list GET /api/patients",
            "TENANT-ISOLATION-001/foreign-read GET /api/patients/{patientId}",
            "TENANT-ISOLATION-001/foreign-reference POST /api/appointments (patientId)",
            "TENANT-ISOLATION-001/foreign-write PUT /api/patients/{patientId}",
        ]
    );
    // No route reads an appointment, so these cannot be settled and must be listed.
    assert!(
        printed.contains("LEGAL-TRANSITIONS-001 leave-final-state POST /api/appointments/{id}/check-in"),
        "{printed}"
    );
    assert!(printed.contains("no route reads a Appointment back"), "{printed}");
}

#[test]
fn reads_a_laravel_app_with_scopes_and_services() {
    let b = scan("bench/fieldwork");
    assert_eq!(b["tenant"]["key"], "team_id");
    assert_eq!(b["principal"]["privileged_roles"], serde_json::json!(["dispatcher"]));
    assert_eq!(b["login"]["path"], "/api/v1/auth/token");
    let order = resource(&b, "WorkOrder");
    assert_eq!(order["ownership"]["key"], "created_by");
    assert_eq!(order["ownership"]["evidence"][0]["name"], "WorkOrderPolicy::update");
    assert_eq!(order["status"]["final_states"], serde_json::json!(["done", "void"]));
    assert_eq!(resource(&b, "Note")["ownership"]["restricts_changes"], false, "a user_id alone is not a rule");

    let finish = route(&b, "POST", "/api/v1/work-orders/{workOrder}/finish");
    assert_eq!(finish["requires_status"][0]["state"], "active", "the guard is in an injected service");
    let void = route(&b, "POST", "/api/v1/work-orders/{workOrder}/void");
    assert_eq!(void["requires_status"].as_array().unwrap().len(), 2, "in_array names two states");
    let read = route(&b, "GET", "/api/v1/work-orders/{workOrder}");
    assert_eq!(read["queries"][0]["names_tenant"], true, "the global scope covers route binding");
}

// ------------------------------------------------------------------ an app without organisations

const READERS: &str = r#"{"actors": [
  {"alias": "librarian", "tenant": "staff", "role": "librarian", "identifier": "l@a.test", "password": "x"},
  {"alias": "ada", "tenant": "ada", "role": "reader", "identifier": "ada@a.test", "password": "x"},
  {"alias": "ben", "tenant": "ben", "role": "reader", "identifier": "ben@a.test", "password": "x"}
]}"#;

#[test]
fn reads_an_app_where_each_customer_is_a_tenant() {
    let b = scan("bench/lantern");
    assert_eq!((&b["tenant"]["model"], &b["tenant"]["key"]), (&"User".into(), &"user_id".into()));
    for (name, key) in [
        ("Hold", "user_id".into()),
        ("CopyJob", "user_id".into()),
        ("Invitation", "user_id".into()),
        ("Reward", Value::Null),
        ("Item", Value::Null),
    ] {
        assert_eq!(resource(&b, name)["tenant_key"], key, "{name}");
    }
    // The checks sit in the controllers, one of them behind a private method.
    assert!(resource(&b, "Hold")["ownership"]["evidence"].to_string().contains("HoldController::destroy"));
    assert_eq!(resource(&b, "CopyJob")["ownership"]["evidence"][0]["name"], "CopyOrderController::assertMine");
    assert_eq!(b["login"]["fields"], serde_json::json!({"device_name": "pruv"}));
}

#[test]
fn makes_no_false_statement_about_lantern() {
    let b = scan("bench/lantern");
    // `throttle:member-auth` is a rate limiter.
    for (method, path) in
        [("POST", "/api/v2/members"), ("POST", "/api/v2/session"), ("GET", "/api/v2/items"), ("POST", "/hooks/printer")]
    {
        assert_eq!(route(&b, method, path)["signed_in"], false, "{path}");
    }
    assert_eq!(route(&b, "GET", "/api/v2/holds")["signed_in"], true);
    // A reward's `role` is no user's role, and couriers have no say over other people's holds.
    assert_eq!(b["principal"]["privileged_roles"], serde_json::json!(["librarian"]));
    // `$hold->refresh()` is Eloquent's, not `ItemDirectory::refresh`, which creates items.
    for r in b["routes"].as_array().unwrap() {
        assert!(!r["creates"].to_string().contains("Item"), "{r}");
    }
    // Two classes called Visit, one of them a model.
    assert_eq!(resource(&b, "Visit")["at"], "app/Models/Visit.php:7");
    // `desk/orders` with a renamed parameter, and a status enum whose name says nothing.
    assert_eq!(route(&b, "PATCH", "/api/v2/desk/orders/{job}")["params"][0]["resource"], "CopyJob");
    let status = &resource(&b, "Hold")["status"];
    assert_eq!(status["states"], serde_json::json!(["waiting", "collected", "lapsed", "withdrawn"]));
    assert_eq!((&status["starts_as"], &status["final_states"]), (&"waiting".into(), &serde_json::json!(["withdrawn"])));
    // `down` puts a dropped column back.
    assert!(!resource(&b, "CopyJob")["fields"].to_string().contains("colour"));
    assert!(!b["questions"].to_string().contains("nothing that limits changes"));
}

#[test]
fn says_what_it_did_not_read() {
    let b = scan("bench/lantern");
    let pages: Vec<&str> = b["not_read"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["kind"] == "Livewire page")
        .map(|n| n["route"].as_str().unwrap())
        .collect();
    assert_eq!(pages, ["GET /", "GET /my/shelf", "GET /my/holds/{hold}", "GET /staff/members"]);
    let questions = b["questions"].to_string();
    for part in [
        "routes/legacy.php defines routes",
        "4 × Livewire page",
        "role `courier` apart",
        "No idempotency key is read or stored by POST /api/v2/holds",
    ] {
        assert!(questions.contains(part), "missing: {part}\n{questions}");
    }
    assert!(!b["routes"].to_string().contains("old-catalogue"));
    // Loaded from the bootstrap file, by `require`, and in `then`.
    assert_eq!(route(&b, "GET", "/staff/holds/{hold}/report")["roles"], serde_json::json!(["librarian"]));
    assert_eq!(route(&b, "GET", "/my/holds/{hold}/slip")["needs_signature"], true);
    // This one asks for a session, the API for a token.
    assert_eq!(route(&b, "GET", "/account/export")["by_session"], true);
    assert!(route(&b, "GET", "/api/v2/holds").get("by_session").is_none());
}

#[test]
fn plans_checks_between_two_customers() {
    let (ids, printed) = checks("bench/lantern", READERS);
    assert_eq!(
        ids,
        [
            "IDEMPOTENT-EFFECT-001/sequential-retry POST /api/v2/donations",
            "IDEMPOTENT-EFFECT-001/sequential-retry POST /api/v2/invitations",
            "LEGAL-TRANSITIONS-001/leave-final-state PATCH /api/v2/desk/orders/{job} (on dropped CopyJob)",
            "TENANT-ISOLATION-001/foreign-list GET /account/export",
            "TENANT-ISOLATION-001/foreign-list GET /api/v2/donations",
            "TENANT-ISOLATION-001/foreign-list GET /api/v2/holds",
            "TENANT-ISOLATION-001/foreign-list GET /api/v2/invitations",
            "TENANT-ISOLATION-001/foreign-read GET /api/v2/desk/orders/{job}",
            "TENANT-ISOLATION-001/foreign-write DELETE /api/v2/desk/orders/{job}",
            "TENANT-ISOLATION-001/foreign-write DELETE /api/v2/holds/{hold}",
            "TENANT-ISOLATION-001/foreign-write PATCH /api/v2/desk/orders/{job}",
            "TENANT-ISOLATION-001/foreign-write POST /my/holds/{hold}/renew",
        ]
    );
    assert!(printed.contains("POST /api/v2/holds: creates a Hold and has no idempotency key"), "{printed}");
    assert!(printed.contains("GET /my/holds/{hold}/slip: its URL has to be signed by the app"), "{printed}");
}

#[test]
fn asks_when_the_app_is_already_broken() {
    // With the check gone, nothing says that the records are private. That has to be asked, not passed over.
    let app = Scratch::copy_of("bench/lantern", "broken-list");
    app.replace("app/Http/Controllers/Api/HoldController.php", "$request->user()->holds()", "Hold::query()");
    let b = app.scan();
    assert_eq!(resource(&b, "Hold")["tenant_key"], Value::Null);
    assert!(
        b["questions"]
            .to_string()
            .contains("Hold has `user_id`, but the scan found no check of it in GET /api/v2/holds."),
        "{}",
        b["questions"]
    );

    let app = Scratch::copy_of("bench/lantern", "broken-read");
    let guard =
        "    public function show(Request $request, CopyJob $job)\n    {\n        $this->assertMine($request, $job);\n";
    app.replace(
        "app/Http/Controllers/Api/CopyOrderController.php",
        guard,
        &guard.replace("        $this->assertMine($request, $job);\n", ""),
    );
    let b = app.scan();
    assert!(
        b["questions"]
            .to_string()
            .contains("CopyJob has `user_id`, but the scan found no check of it in GET /api/v2/desk/orders/{job}."),
        "{}",
        b["questions"]
    );
}

// ------------------------------------------------------------------ small apps

const MODELS: [(&str, &str); 3] = [
    ("app/Models/User.php", "<?php namespace App\\Models; class User extends Authenticatable { protected $guarded = []; }"),
    ("app/Models/Post.php", "<?php namespace App\\Models; class Post extends Model { public function getRouteKeyName(): string { return 'slug'; } }"),
    (
        "database/migrations/1_create.php",
        "<?php return new class extends Migration { public function up() {
            Schema::create('users', function ($table) { $table->id(); $table->string('email'); $table->string('password'); });
            Schema::create('posts', function ($table) { $table->id(); $table->string('slug'); $table->foreignId('user_id')->constrained(); $table->string('title'); $table->string('status'); });
        } };",
    ),
];

fn small(name: &str, files: &[(&str, &str)]) -> Scratch {
    let app = Scratch::new(name);
    app.write("artisan", "");
    for (file, text) in MODELS.iter().chain(files) {
        app.write(file, text);
    }
    app
}

#[test]
fn reads_a_next_app_where_each_user_is_a_tenant() {
    let app = Scratch::new("next-personal");
    app.write("package.json", r#"{"dependencies": {"next": "15"}}"#);
    app.write(
        "prisma/schema.prisma",
        "model User {\n  id Int @id\n  email String\n  passwordHash String\n  notes Note[]\n}\nmodel Note {\n  id Int @id\n  text String\n  ownerId Int\n  owner User @relation(fields: [ownerId], references: [id])\n}\n",
    );
    app.write(
        "app/api/notes/route.ts",
        "export async function GET() { const user = await requireUser(); return Response.json(await prisma.note.findMany({ where: { ownerId: user.id } })); }
        export async function POST(req) { const user = await requireUser(); const body = await req.json(); return Response.json(await prisma.note.create({ data: { text: body.text, ownerId: user.id } })); }",
    );
    app.write(
        "app/api/notes/[id]/route.ts",
        "export async function DELETE(req, { params }) { const user = await requireUser(); const note = await prisma.note.findUnique({ where: { id: params.id } });
        if (note.ownerId !== user.id) return Response.json({}, { status: 403 }); await prisma.note.delete({ where: { id: note.id } }); return Response.json({}); }",
    );
    let b = app.scan();
    assert_eq!((&b["tenant"]["model"], &resource(&b, "Note")["tenant_key"]), (&"User".into(), &"owner_id".into()));
    let (ids, _) = compile(&app, READERS);
    assert_eq!(
        ids,
        [
            "TENANT-ISOLATION-001/foreign-list GET /api/notes",
            "TENANT-ISOLATION-001/foreign-write DELETE /api/notes/{id}"
        ]
    );
}

#[test]
fn does_not_take_public_posts_for_private_ones() {
    let app = small(
        "blog",
        &[
            (
                "routes/api.php",
                "<?php use App\\Http\\Controllers\\PostController; use App\\Http\\Controllers\\LoginController;
                Route::post('login', LoginController::class);
                Route::middleware('auth:sanctum')->group(function () { Route::apiResource('posts', PostController::class); });",
            ),
            (
                "app/Http/Controllers/LoginController.php",
                "<?php namespace App\\Http\\Controllers; class LoginController { public function __invoke($request) { $request->validate(['email' => 'required', 'password' => 'required']); } }",
            ),
            (
                "app/Http/Controllers/PostController.php",
                "<?php namespace App\\Http\\Controllers; use App\\Models\\Post; class PostController {
                public function index() { return Post::latest()->get(); }
                public function store(Request $request) { $request->validate(['title' => 'required']); return Post::create(['user_id' => $request->user()->id, 'title' => $request->input('title')]); }
                public function show(Post $post) { return ['post' => $post, 'mine' => $post->user_id === auth()->id()]; }
                public function destroy(Request $request, Post $post) { abort_if($post->user_id !== $request->user()->id, 403); $post->delete(); }
                }",
            ),
        ],
    );
    let b = app.scan();
    assert_eq!(b["tenant"], Value::Null, "everyone may read posts");
    assert_eq!(resource(&b, "Post")["ownership"]["restricts_changes"], true);
    assert_eq!(
        resource(&b, "Post")["ownership"]["evidence"].as_array().unwrap().len(),
        1,
        "`mine` is shown, not enforced"
    );
    assert_eq!(route(&b, "GET", "/api/posts/{post}")["params"][0]["key"], "slug");
    let (ids, _) = compile(&app, READERS);
    assert_eq!(ids, ["OBJECT-OWNERSHIP-001/non-owner-write DELETE /api/posts/{post}"]);
}

#[test]
fn reads_sign_in_from_every_place_it_is_asked_for() {
    let app = small(
        "sign-in",
        &[
            (
                "app/Providers/RouteServiceProvider.php",
                "<?php namespace App\\Providers; class RouteServiceProvider extends ServiceProvider { public function boot() {
                $this->routes(function () { Route::prefix('v1')->middleware('api')->group(base_path('routes/api.php')); });
                } }",
            ),
            (
                "routes/api.php",
                "<?php use App\\Http\\Controllers\\PostController; use App\\Http\\Controllers\\ListController;
                Route::get('open', fn () => 1)->middleware('throttle:auth');
                Route::get('basic', fn () => 1)->middleware('auth.basic');
                Route::get('class', fn () => 1)->middleware(\\Illuminate\\Auth\\Middleware\\Authenticate::using('sanctum'));
                Route::get('session', fn () => 1)->middleware('auth.session');
                Route::get('odd', fn () => 1)->middleware('partner-auth');
                Route::group(['prefix' => 'g', 'middleware' => ['auth']], function () {
                    Route::get('in', fn () => 1);
                    Route::get('out', fn () => 1)->withoutMiddleware('auth');
                });
                Route::resource('posts', PostController::class)->only(['index', 'store', 'edit']);
                Route::match(['get', 'post'], 'lists', ListController::class);
                Route::get(config('x'), fn () => 1);",
            ),
            (
                "app/Http/Controllers/PostController.php",
                "<?php namespace App\\Http\\Controllers; class PostController { public function __construct() { $this->middleware('auth')->except('index'); }
                public function index() {} public function store() {} public function edit() {} }",
            ),
            (
                "app/Http/Controllers/ListController.php",
                "<?php namespace App\\Http\\Controllers; class ListController implements HasMiddleware { public static function middleware(): array { return ['auth']; } public function __invoke() {} }",
            ),
        ],
    );
    let b = app.scan();
    for (method, path, signed_in) in [
        ("GET", "/v1/open", false),
        ("GET", "/v1/basic", true),
        ("GET", "/v1/class", true),
        ("GET", "/v1/session", false),
        ("GET", "/v1/odd", false),
        ("GET", "/v1/g/in", true),
        ("GET", "/v1/g/out", false),
        ("GET", "/v1/posts", false),
        ("POST", "/v1/posts", true),
        ("GET", "/v1/posts/{post}/edit", true),
        ("GET", "/v1/lists", true),
        ("POST", "/v1/lists", true),
    ] {
        assert_eq!(route(&b, method, path)["signed_in"], signed_in, "{method} {path}");
    }
    assert_eq!(route(&b, "GET", "/v1/g/in")["by_session"], true);
    assert!(route(&b, "GET", "/v1/class").get("by_session").is_none(), "using('sanctum') names a guard");
    assert!(b["questions"].to_string().contains("Middleware `partner-auth` guards 1 route."), "{}", b["questions"]);
    assert_eq!(b["not_read"][0]["kind"], "Route with a computed path");
}

#[test]
fn does_not_guess_effects_or_final_states() {
    let app = small(
        "effects",
        &[
            (
                "routes/api.php",
                "<?php use App\\Http\\Controllers\\PostController;
                Route::middleware('auth')->group(function () {
                    Route::get('names', [PostController::class, 'names']);
                    Route::post('posts', [PostController::class, 'store']);
                    Route::post('posts/{post}/retire', [PostController::class, 'retire']);
                    Route::post('posts/{post}/block', [PostController::class, 'block']);
                });",
            ),
            (
                "app/Http/Controllers/PostController.php",
                "<?php namespace App\\Http\\Controllers; use App\\Models\\Post; use App\\Models\\User; use App\\Support\\Answer; class PostController {
                public function names() { return (new Post)->getTable(); }
                public function store(Request $request) { User::firstOrCreate(['email' => 'x']); $post = $request->draft ?? new Post; $post->title = 'x'; $post->save(); return $post; }
                public function retire(Post $post) { abort_unless($post->status === 'live', 409); $post->update(['status' => 'retired']); }
                public function block(Post $post, Answer $answer) {
                    if (! $answer->isFinal()) { return false; }
                    $label = match (true) { $post->status === 'retired' => 'old', default => 'new' };
                    abort_unless($post->status === 'live', 409); $post->update(['status' => 'blocked']);
                } }",
            ),
            ("app/Support/Answer.php", "<?php namespace App\\Support; class Answer { public $status; public function isFinal(): bool { return $this->status === 'blocked'; } }"),
            // Only a console command calls this one.
            ("app/Actions/Unblock.php", "<?php namespace App\\Actions; use App\\Models\\Post; class Unblock { public function handle(Post $post) { if ($post->status !== 'blocked') { return; } $post->update(['status' => 'live']); } }"),
        ],
    );
    let b = app.scan();
    assert!(route(&b, "GET", "/api/names").get("creates").is_none(), "a new object that is never saved");
    assert_eq!(route(&b, "POST", "/api/posts")["creates"], serde_json::json!(["User", "Post"]));
    let questions = b["questions"].to_string();
    assert!(
        questions.contains("No idempotency key is read or stored by POST /api/posts (Post)."),
        "`firstOrCreate` was on another model: {questions}"
    );
    assert_eq!(
        resource(&b, "Post")["status"]["final_states"],
        serde_json::json!(["retired"]),
        "blocked posts can go live again"
    );
}

#[test]
fn tells_a_guard_from_its_opposite() {
    let app = small(
        "polarity",
        &[
            (
                "routes/api.php",
                "<?php use App\\Http\\Controllers\\PostController;
                Route::middleware('auth')->group(function () {
                    Route::post('posts/{post}/buy', [PostController::class, 'buy']);
                    Route::post('posts/{post}/publish', [PostController::class, 'publish']);
                    Route::post('posts/{post}/archive', [PostController::class, 'archive']);
                });",
            ),
            (
                "app/Http/Controllers/PostController.php",
                "<?php namespace App\\Http\\Controllers; use App\\Models\\Post; class PostController {
                public function buy(Request $request, Post $post) { abort_if($post->user_id === $request->user()->id, 422, 'This is yours already.'); $post->update(['title' => 'sold']); }
                public function publish(Post $post) { abort_unless($post->status !== 'archived', 409); $post->update(['status' => 'published']); }
                public function archive(Request $request, Post $post) {
                    if (! $post->user->is($request->user())) { logger('no'); throw new Denied; }
                    if ($post->status !== 'draft' && $post->status !== 'published') { return response('no', 409); }
                    $post->status = 'archived'; $post->save();
                } }",
            ),
        ],
    );
    let b = app.scan();
    let post = resource(&b, "Post");
    assert_eq!(
        post["ownership"]["evidence"],
        serde_json::json!([{"name": "PostController::archive", "at": "app/Http/Controllers/PostController.php:5"}])
    );
    assert_eq!(post["status"]["final_states"], serde_json::json!(["archived"]));
    assert!(
        route(&b, "POST", "/api/posts/{post}/publish").get("requires_status").is_none(),
        "it only says what is refused"
    );
}
