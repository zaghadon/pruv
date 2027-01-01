# pruv

[![CI](https://github.com/zaghadon/pruv/actions/workflows/ci.yml/badge.svg)](https://github.com/zaghadon/pruv/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/zaghadon/pruv)](https://github.com/zaghadon/pruv/releases/latest)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue)](LICENSE)

Most web apps have to keep the same few promises. One customer never sees another's data. Only the owner changes a record. A retried payment is taken once. A cancelled invoice stays cancelled.

pruv calls these laws. It reads your **Next.js** or **Laravel** app, works out what each law means for your code, writes the tests, runs them, and tells you what held, what broke and what it could not check.

```console
$ pruv check

TENANT-ISOLATION-001  Tenant isolation
  held          11 checks

IDEMPOTENT-EFFECT-001  Idempotent effect
  VIOLATED      sequential-retry   POST /api/v1/work-orders/{workOrder}/charges
                count again: 1 more (GET /api/v1/charges):
                2 new records, expected 1
                look at app/Http/Controllers/ChargeController.php:22
                stores `idempotency_key`, but the handler never reads
                an Idempotency-Key header

LEGAL-TRANSITIONS-001  Final states are final
  VIOLATED      leave-final-state  POST /api/v1/work-orders/{workOrder}/void
                (on done WorkOrder)
                north_dispatcher reads it again (GET /api/v1/work-orders/1):
                the record changed: state "done" -> "void"
                look at app/Http/Controllers/WorkOrderStateController.php:30
                acts without checking the current `state`
  held          3 checks
```

That is a run, shortened and wrapped, on [Fieldwork](bench/fieldwork), one of the test apps in this repository, with two of its guards removed.

> [!NOTE]
> pruv is young. It has been measured on small apps written for testing, and the first scan of unfamiliar code has had gaps every time. Read [how far to trust it](#how-far-to-trust-it) before you rely on a clean result.

## Install

pruv is a single binary for macOS and Linux. Download the one for your machine from the [latest release](https://github.com/zaghadon/pruv/releases/latest), or in a terminal:

```bash
# Or x86_64-apple-darwin, x86_64-unknown-linux-musl, aarch64-unknown-linux-musl
target=aarch64-apple-darwin
url=https://github.com/zaghadon/pruv/releases/latest/download
curl -fsSL "$url/pruv-$target.tar.gz" | tar xz
sudo install "pruv-$target/pruv" /usr/local/bin/pruv
```

Or build it with Rust 1.90 or newer and a C compiler:

```bash
cargo install --locked --git https://github.com/zaghadon/pruv --tag v0.2.0
```

The tests it writes run on Node 22 or newer for Next.js, and on your app's own PHPUnit for Laravel.

## Use it

**1. Scan.** This only reads the source. It writes what it found to `pruv.json`, the *binding*.

```bash
pruv scan path/to/app
```

**2. Read the binding.** The scan lists what it had to infer, such as which states are final, and what it saw but cannot check. Correct `pruv.json` where it is wrong: a law is only as good as the facts under it. Then commit it.

**3. Name some test users** in `pruv.actors.json`, at least one in each of two tenants. Use test accounts only.

```json
{
  "actors": [
    { "alias": "acme_admin", "tenant": "acme", "role": "admin",
      "identifier": "alice@acme.test", "password": "..." },
    { "alias": "acme_member", "tenant": "acme", "role": "member",
      "identifier": "bob@acme.test", "password": "..." },
    { "alias": "globex_admin", "tenant": "globex", "role": "admin",
      "identifier": "carol@globex.test", "password": "..." }
  ]
}
```

**4. Check.** A Laravel app is checked by PHPUnit against its test database. A Next.js app is checked while it runs.

```bash
pruv check path/to/app                                      # Laravel
pruv check path/to/app --base-url http://127.0.0.1:3000     # Next.js
```

> [!WARNING]
> The checks write data. On Laravel each test is rolled back. On Next.js the records stay, so point it at a throwaway database. pruv refuses an address that is not on your machine unless you pass `--allow-remote`.

[docs/usage.md](docs/usage.md) covers test users, editing the binding, exit codes for CI and the report.

## Prove it

Tests can't try every moment at which two requests overlap. `pruv prove` writes a model of your app in [Lean](https://lean-lang.org), with a theorem for each law on each route, and has Lean check it. Where a law doesn't follow, it shows the steps that break it:

```console
$ pruv prove

LEGAL-TRANSITIONS-001  Final states are final
  RACE             POST /api/v1/work-orders/{workOrder}/finish
                   writes `done` only from `active`: checked before the write,
                   with nothing to keep it still (app/Services/WorkOrderLifecycle.php:20)
                   1. a WorkOrder is `active`, and two requests arrive
                   2. POST .../finish checks `state` and sees `active`
                   3. POST .../void makes it `void`
                   4. the first request goes on and makes it `done`
```

Every check holds on that app, because they send one request at a time. On a running server, both requests were accepted in about 100 of 150 tries.

The proof is about what pruv read in your source, and it can misread. `pruv verify` proves the laws and also runs the checks, so each theorem's facts are tried on the running code. [docs/proofs.md](docs/proofs.md) says what is proved, what isn't, and what you need to install.

## The laws

| Law | What pruv tries | CWE |
| --- | --- | --- |
| `TENANT-ISOLATION-001` | A user of another tenant reads, lists, changes and refers to a record | 639, 566 |
| `OBJECT-OWNERSHIP-001` | A colleague without a privileged role changes or deletes a record they do not own | 639, 862 |
| `IDEMPOTENT-EFFECT-001` | The same request is sent again with the same key, one after another and in parallel | 837 |
| `LEGAL-TRANSITIONS-001` | Every other state-changing action is tried on a record in a final state | 841 |

`pruv laws` lists them, and `pruv laws TENANT-ISOLATION-001` shows one in full, including what it does *not* show.

## How it works

```
source ──scan──▶ binding ──plan──▶ checks ──emit──▶ node:test or PHPUnit ──run──▶ report
                 pruv.json   ▲
                             └── laws/*.yaml
```

- **The verdict comes from running your code.** Static analysis decides what to try and where to look afterwards. It never decides whether a law is broken.
- **Every refusal has a positive control.** After the forbidden request is refused, someone who is allowed makes the same request. If that fails too, the refusal proved nothing, and the result is `inconclusive` instead of `held`.
- **The generated tests are yours.** They are plain `node:test` or PHPUnit files and run without pruv. So is the Lean project.

More in [docs/how-it-works.md](docs/how-it-works.md).

## How far to trust it

`held` means the requests pruv sent showed no violation. It is not a proof.

| Measured on | Faults planted | Caught | False alarms |
| --- | --- | --- | --- |
| [Lantern](bench/lantern), Laravel, every customer their own tenant | 12 | 12 | 0 |
| [Fieldwork](bench/fieldwork), Laravel, teams and policies | 4 | 4 | 0 |
| [authz-bench](https://github.com/zaghadon/authz-bench), one Laravel and one Next.js app | 24 | 24 | 0 |

For proofs the question is the other way round: can a broken app be proved right? With the same faults planted, no law that a fault breaks was still proved.

pruv was built with these apps in view, so the table shows that it works, not how well it will do on your code. Lantern, Fieldwork and the Next.js app run in CI, and you can [run them yourself](CONTRIBUTING.md#benchmarks). [docs/measurements.md](docs/measurements.md) has the details, including what went wrong on first contact with a larger app.

**Not covered yet:** Livewire and Volt components, server actions, the Pages Router, GraphQL, queued jobs, raw SQL, file storage, sign-in with one-time codes or a hosted provider, and data layers other than Prisma and Eloquent. The [full list](docs/usage.md#limits) is longer.

## Related work

[Hadrian](https://github.com/praetorian-inc/hadrian) tests roles against every endpoint of an API you already have a definition for. pruv starts from source code, and also covers idempotency and state.

## Contributing

The most useful report is a fact the scan got wrong. See [CONTRIBUTING.md](CONTRIBUTING.md). To report a security problem in pruv itself, see [SECURITY.md](SECURITY.md).

## License

[Apache-2.0](LICENSE)
