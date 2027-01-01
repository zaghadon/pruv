# Proofs

`pruv check` sends requests and looks at what happens. It can't send every request, and it can't try every moment at which two of them overlap. `pruv prove` covers that side: it writes a small model of your app in [Lean](https://lean-lang.org), with a theorem for each law on each route, and has Lean check it.

```bash
pruv prove path/to/app
```

It reads the source and runs nothing of your app, so it needs no test users and no database. It needs Lean, which takes about 3 GB of disk. If you have [elan](https://lean-lang.org/install), it fetches the right version the first time. Otherwise unpack a [release](https://github.com/leanprover/lean4/releases) and name its folder with `--lean` or `PRUV_LEAN`.

- [What a result means](#what-a-result-means)
- [What is proved](#what-is-proved)
- [What is not](#what-is-not)
- [Proofs and tests together](#proofs-and-tests-together)
- [When pruv cannot see a guard](#when-pruv-cannot-see-a-guard)
- [Checking it without pruv](#checking-it-without-pruv)

## What a result means

| Result | Meaning |
| --- | --- |
| `proved` | The law follows from what pruv read in the source, for any number of requests in any order |
| `RACE` | It breaks when two requests overlap. The steps are listed |
| `BROKEN` | It breaks without any overlap |
| `open` | A fact is missing or unclear, so there is no theorem either way |

Lean checks `RACE` and `BROKEN` too: it replays the steps in the model and confirms that they end badly.

| Exit code | Meaning |
| --- | --- |
| 0 | Every law is proved |
| 1 | A law breaks in the model |
| 2 | pruv could not run |
| 3 | Nothing breaks, but something is open |

## What is proved

The model has a table of records and any number of requests in flight. Each request goes through a route that is described by a few facts: whom it turns away, which states it accepts and writes, and whether anything can happen between its check and its write.

Take a service that finishes a work order:

```php
abort_unless($order->state === WorkOrderState::Active, 409);
$order->update(['state' => WorkOrderState::Done]);
```

Tests pass: a void order can't be finished. But another request can void the order between those two lines, and then this one finishes it anyway.

```console
  RACE             POST /api/v1/work-orders/{workOrder}/finish
                   writes `done` only from `active`: checked before the write, with nothing to keep it still (app/Services/WorkOrderLifecycle.php:20)
                   1. a WorkOrder is `active`, and two requests arrive
                   2. POST /api/v1/work-orders/{workOrder}/finish checks `state` and sees `active`
                   3. POST /api/v1/work-orders/{workOrder}/void makes it `void`
                   4. the first request goes on and makes it `done`
```

Asking for the state in the statement that writes it closes the gap, and so does a row lock around both lines:

```php
$moved = WorkOrder::whereKey($order->id)
    ->where('state', WorkOrderState::Active)
    ->update(['state' => WorkOrderState::Done]);
abort_if($moved === 0, 409);
```

Now the route is `proved`. [bench/races.mjs](../bench/races.mjs) does this on a running server; [measurements.md](measurements.md#proofs) has the numbers.

A check counts if it stands between the record and the write. It has to look at that same record, come before the write, and end the code that writes. A helper that only returns, an `abort` inside a `try` that catches it, or a check on another record doesn't do that, and pruv then says `open`.

The two models are [Records.lean](../lean/Pruv/Records.lean) and [Creation.lean](../lean/Pruv/Creation.lean). In each, one function called `next` is the whole meaning, and it is short enough to read.

| Law | What makes it provable |
| --- | --- |
| `TENANT-ISOLATION-001` | Every lookup of the record is limited to the signed-in user's own tenant |
| `OBJECT-OWNERSHIP-001` | The route turns away everyone but the owner and the privileged roles |
| `IDEMPOTENT-EFFECT-001` | It stores the request's key in a column with a unique index |
| `LEGAL-TRANSITIONS-001` | It refuses final states under a lock, or in the statement that writes |

## What is not

**A proof is about the model, not about your code.** It says: if the routes do what pruv read, the law can't be broken. pruv reads the source again for every proof. When it can't trace a guard to the signed-in user, or can't tell that the guard always runs, it says `open`. But it can misread. That's what the tests are for.

Every theorem also takes this for granted:

- One database statement takes effect at once.
- A record never moves to another tenant or owner. If a route's request can change that column, the law is `open`.
- A condition on another column, such as `method === 'card'`, is not part of the model. Where a race depends on one, the result names it, and you have to see whether both requests can reach the same record.
- Where a fact says that a row is locked or a column is unique, the database enforces it. SQLite has no row locks.
- Other code may change any record at any time, within the lines above.

And some things are outside the model altogether: which records a list under a parent shows, effects outside the database such as a charge at a payment provider, whether a stuck request is ever finished, and the routes pruv doesn't read.

## Proofs and tests together

```bash
pruv verify path/to/app                                      # Laravel
pruv verify path/to/app --base-url http://127.0.0.1:3000     # Next.js
```

This proves the laws and runs the checks of `pruv check`, and puts both on one record, `pruv-manifest.json`. The checks try the same facts that the theorems rest on.

| Model | Tests | Result |
| --- | --- | --- |
| proved | held | `proved, tested` |
| proved | none could run | `proved` |
| proved | violated | `VIOLATED`. The theorem was about facts that the code doesn't keep |
| race | held | `RACE`. Most tests send one request at a time |
| broken | held | `disagrees`. Something stops it that the scan missed |
| open | held | `tested` |

The record names Lean's version, the axioms used, the facts under each theorem, and hashes of the source, the binding and the Lean file.

## When pruv cannot see a guard

Some guards are out of its sight: row-level security in the database, a tenant set in middleware, a lock in a package. You can vouch for one on its route in `pruv.json`, with the reason:

```json
{
  "method": "GET",
  "path": "/api/orders",
  "vouch": { "tenant": "row-level security on orders, see 2026_01_rls.sql" }
}
```

| Key | What you vouch for |
| --- | --- |
| `tenant` | Users of other tenants are turned away |
| `owner` | Users who neither own the record nor have a privileged role are turned away |
| `status` | A record in a final state is refused at the very moment of the write |
| `once` | The same request sent again is recognised, also while the first one runs |

The theorem then rests on your word, and the output and the record say so. The tests still try it.

Nothing else in `pruv.json` stands in for a guard. The file says what you intend, such as which states are final. What the code does about it is read from the source each time, so a proof can't outlive the guard it was about.

## Checking it without pruv

The Lean project is written to `pruv-proof/` in your app, library included. Anyone with Lean can check it:

```bash
cd pruv-proof && lake build
```

`pruv prove --write-only` stops after writing it. The file ends by printing the axioms each theorem rests on. They should be `propext`, `Classical.choice` and `Quot.sound`, which are Lean's own. pruv refuses anything else, such as the `sorryAx` of an unfinished proof.
