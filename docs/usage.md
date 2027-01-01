# Using pruv

The [README](../README.md#use-it) has the four steps. This page has the details.

- [The binding](#the-binding)
- [Test users](#test-users)
- [Checking a Laravel app](#checking-a-laravel-app)
- [Checking a Next.js app](#checking-a-nextjs-app)
- [Results and exit codes](#results-and-exit-codes)
- [Limits](#limits)

## The binding

`pruv scan` writes `pruv.json`. It holds the facts about your app that the laws need: the tenant key, which routes reach which resource, who owns what, and which states are final. The important ones carry a `basis`:

| `basis` | Meaning |
| --- | --- |
| `found` | Stated in the source |
| `inferred` | Worked out from names or patterns. Worth a look |
| `declared` | Written by you |

What the scan could not settle is listed under `questions`, and what it saw but cannot check under `not_read`.

Some things only you can add:

- **`"must_not_repeat": true`** on a route: the same request sent twice must take effect once, even without an idempotency key.
- **`"tenant_key"`** on a resource that should be private, when the code never limits it to its owner.
- **`"example"`** on a body field, when the value pruv makes up is rejected.
- **`"vouch"`** on a route, when a guard is out of pruv's sight and a [proof](proofs.md#when-pruv-cannot-see-a-guard) needs it.
- **`login.fields`**, when signing in needs more than a name and a password, such as a device name.

Keep `pruv.json` under version control. If a guard is removed later, a fresh scan may no longer know that the guard was ever there, while the committed binding still does.

Scanning again replaces the file, including your edits, so `pruv scan` asks for `--force` first. `pruv scan -o -` prints a new scan without writing it. `pruv check` warns when the source has routes the binding does not list.

## Test users

`pruv.actors.json` lists at least one user in each of two tenants. The ownership law also needs a second user in the first tenant without a privileged role. Where each customer is their own tenant, two ordinary users are enough.

Use test accounts only. The file holds their passwords.

On Laravel, a user with `create` is added if missing, through the model's factory if it has one:

```json
{
  "alias": "ada", "tenant": "ada", "role": "reader",
  "identifier": "ada@example.test", "password": "...",
  "create": { "name": "Ada", "email": "ada@example.test", "role": "reader" }
}
```

## Checking a Laravel app

```bash
pruv check path/to/app
```

The checks run in-process under your app's PHPUnit, with its `phpunit.xml`, and every test is rolled back. An in-memory database is migrated and seeded by pruv. Any other one has to be migrated already.

While it is checked, the app cannot call other services over Laravel's HTTP client, so no payment provider or SMS gateway is contacted that way. `PRUV_ALLOW_HTTP=1` lifts that. Code that uses another client is not held back.

## Checking a Next.js app

Build and start the app with a throwaway database, then:

```bash
pruv check path/to/app --base-url http://127.0.0.1:3000
```

The records the checks create stay in the database. pruv refuses an address that is not on your machine unless you pass `--allow-remote`.

## Results and exit codes

| Result | Meaning |
| --- | --- |
| `violated` | The requests broke the law. The report shows each one |
| `held` | The requests showed no violation |
| `inconclusive` | The requests could not settle it, for example because the allowed user was refused too |
| `needs binding` | A fact is missing that only you can add |
| `not evaluated` | This kind of check does not run on this stack |

| Exit code | Meaning |
| --- | --- |
| 0 | Every check held |
| 1 | A law is violated |
| 2 | pruv could not run |
| 3 | Nothing is violated, but some check was inconclusive |

The full record goes to `pruv-report.json`: every request sent, the routes that were not exercised, and a hash of the source and the binding.

`pruv compile` writes the tests without running them. They land in `tests/Pruv/` on Laravel and `pruv/` on Next.js, and run without pruv.

## Limits

- **Checks prove nothing.** Routes, inputs and timings that were not tried stay unknown. [Proofs](proofs.md) cover inputs and timings, for a model of the app.
- **Not covered:** Livewire and Volt components, server actions, the Pages Router, GraphQL, queued jobs, raw SQL, file storage, and data layers other than Prisma and Eloquent. The scan says so when it meets Livewire pages, server actions, Pages Router endpoints or route files that nothing loads. It does not detect the others.
- **An app that is already broken can hide what is private.** If no route limits a record to its owner any more, the scan can only ask.
- **Rules based on role alone**, such as "only an admin may cancel", have no law yet.
- **Sign-in** has to be one request with a password that returns a token or a cookie. One-time codes, hosted sign-in and NextAuth do not work yet.
- **A web route that answers with a redirect** can be shown to turn other users away. When its guard is missing, the result is `inconclusive` unless a change can be seen, because a redirect does not say what happened.
- **Values with a meaning** cannot be made up. When creating a record takes stock or credit, give the test user what it needs and set an `example` in the binding.
- **Users who belong to several tenants** are not modelled. Each test user acts in one.
- **Parallel retries are not checked on Laravel**, because its tests run in one process. `pruv prove` covers them in the model.
- **Windows** is untested.
