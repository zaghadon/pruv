# What has been measured

Run on 2027-01-01 with pruv 0.3.0 on macOS (Apple silicon), Node 22, PHP 8.5, PostgreSQL 16 and in-memory SQLite.

| App | What was done | Result |
| --- | --- | --- |
| [Lantern](../bench/lantern), Laravel | 12 guards removed, one at a time | 12 of 12 caught by exactly the matching check |
| Lantern | 1 route declared `must_not_repeat` that does repeat | caught |
| [Fieldwork](../bench/fieldwork), Laravel | 4 guards removed, one at a time | 4 of 4 caught by exactly the matching checks |
| [authz-bench](https://github.com/zaghadon/authz-bench) 0.1.0, Laravel and Next.js | 8 variants with one planted bug each | 8 of 8 caught, no other law reported |
| authz-bench, Laravel | 9 further guards removed, one at a time | 9 of 9 caught by exactly the matching check |
| authz-bench, Next.js | 7 further guards removed, in one build | 7 of 7 caught, nothing else reported |
| All four apps, unchanged | | no violations, nothing inconclusive |

[CONTRIBUTING.md](../CONTRIBUTING.md#benchmarks) says how to repeat them. authz-bench is a companion benchmark of small multi-tenant apps with labelled bugs, by the same author. On every change, CI repeats the Lantern and Fieldwork rows and the Next.js part of the authz-bench ones.

## How to read these

**pruv was built with these apps in view.** The table shows that it works, not how well it will do on your code. All of the apps are small and tidy, and they were written for testing.

**On first contact with unfamiliar code the scan had gaps every time.** These are the better forecast for a new app:

- *A larger private Laravel app.* The first version planned no checks at all and made several false statements. The app did its work in injected action classes and checked ownership in controllers. pruv was then changed until its models, status enums, columns and sign-in requirements matched the source, and it planned 9 checks. Four values still had to be set by hand in the binding before they could all run. Lantern repeats those patterns in a made-up app. The app is private, so only the accuracy of the scan is reported here.
- *Fieldwork, read cold.* The scan got the tenant, ownership, sign-in and all 13 routes right, and missed the whole state lifecycle, which sat in an injected service.
- *A Next.js fixture, read cold.* The scan missed that `upsert` creates records.

These are fixed. Expect others like them.

**The parallel check can miss a race.** A single burst missed a real one in up to 6 of 16 tries. pruv now sends eight bursts, which caught that race in 40 of 40 (measured in December 2026). A narrower race could still slip through.

## Proofs

Run on 2027-01-01 with Lean 4.37.1, on the scanner that `pruv prove` uses.

**Can a broken app be proved right?** [bench/proofs.mjs](../bench/proofs.mjs) plants the faults above in the source and proves the app again, once with the binding from before the fault and once with a fresh scan.

| App | Unchanged | Laws that the faults break | Still proved |
| --- | --- | --- | --- |
| Lantern | 12 proved, 3 races, 1 open | 13 | 0 |
| Fieldwork | 14 proved, 3 races | 14 | 0 |
| authz-bench, Laravel | 15 proved | 9 | 0 |
| authz-bench, Next.js | 15 proved | 7 | 0 |

41 of the 43 came out as broken or as a race, with the binding from before. The other two have no theorem in either case. A fresh scan of a broken app can lose sight of a law altogether, because nothing shows any more that the records are private. That happened with 5 of them, which is a reason to commit `pruv.json`.

The first run of this benchmark proved 11 broken laws: the scan took any global scope for a tenant scope, without reading it. Trying to fool it by hand turned up four more, such as a guard inside an `if`. Later, seven ways to place a check where it stops nothing still passed: in a helper that only returns, after the write, inside a `try` that catches it, on another record. These are fixed, and `tests/prove.rs` now holds more than 60 ways to weaken a guard that must not pass. Expect others like them, and use `pruv verify`, which also runs the code.

**Are the races real?** [bench/races.mjs](../bench/races.mjs) starts Fieldwork with eight PHP workers and sends `finish` and `void` for the same work order at once.

| | Checks | Model | Both requests accepted |
| --- | --- | --- | --- |
| As written | all held | race | 98 to 118 of 150, in five runs |
| With the state asked for in the write | all held | proved | 0 of 600, in five runs |
