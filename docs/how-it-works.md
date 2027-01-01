# How pruv works

```
source ──scan──▶ binding ──plan──▶ checks ──emit──▶ node:test or PHPUnit ──run──▶ report
                 pruv.json   ▲
                             └── laws/*.yaml
```

| Step | Code | What it does |
| --- | --- | --- |
| Scan | [src/scan](../src/scan) | Parses the source with tree-sitter and collects facts |
| Plan | [src/plan.rs](../src/plan.rs) | Turns each law and the binding into a list of requests |
| Emit | [src/emit.rs](../src/emit.rs) | Writes the requests as tests for your app's own runner |
| Run | [runtime](../runtime) | Sends them and compares what happened |
| Report | [src/report.rs](../src/report.rs) | Writes `pruv-report.json` and the summary |

`pruv prove` takes another way from the same binding:

| Step | Code | What it does |
| --- | --- | --- |
| Read again | [src/scan](../src/scan) | Collects how each guard works: filters, scopes, locks, indexes |
| State | [src/prove.rs](../src/prove.rs) | Writes those facts as a Lean file, with a theorem for each law on each route |
| Check | [src/lean.rs](../src/lean.rs), [lean](../lean) | Has Lean check every theorem, and refuses any hole in a proof |
| Join | [src/manifest.rs](../src/manifest.rs) | Puts theorems and test results on one record |

## Finding facts

- **Names are resolved, not matched.** On Laravel, pruv follows imports, injected services and declared types to the code that runs. It does not guess from a method's name, and it says which routes change something without a visible effect.
- **Ownership is not assumed.** A `created_by` column alone is not a rule. The ownership law applies only where the code itself turns other users away, or where you declare it.
- **A tenant can be one customer.** Without an organisation, a record counts as private when the code shows it to its owner only. A post that everyone can list does not. When some routes check the owner and others do not, the scan names the ones that do not.

## Reaching a verdict

- **Every refusal has a positive control.** After the forbidden request is refused, someone who is allowed makes the same request. If that fails too, the refusal proved nothing, and the result is `inconclusive`.
- **Leads are not verdicts.** The "look at" line under a violation comes from static analysis and only says where to start reading. The verdict comes from running the code.
- **Requests stay as separate as on a server.** Between two requests of a Laravel test, pruv clears the signed-in user and the guard. A route that asks for a web session gets one, and a token is never let in where a server would refuse it.
- **Races are tried more than once.** The parallel retry sends eight bursts. One burst missed a real race in up to 6 of 16 tries. Eight caught it in 40 of 40. A narrower race could still slip through.

## Reaching a proof

- **Lean decides, pruv only asks.** A mistake in `src/prove.rs` can make Lean refuse a theorem, or ask about wrong facts. It can't make a false theorem pass.
- **A guard is traced, or it doesn't count.** A tenant filter counts when its value comes from the signed-in user and no row gets around it. A lock counts when the locked record is the one that is checked, in the transaction that writes. Anything less is `open`.
- **Hints and evidence are kept apart.** To pick tests, it's enough that a model has some global scope. For a proof, the scope has to be read.
- **Theorems hold next to any other code.** Code that pruv didn't read may change any record between two steps of a request. Counterexamples only use the app's own routes.

[proofs.md](proofs.md) has the rest.

## Laws

A file in [laws](../laws) holds a law's statement, the facts it needs, what it does not show, its statement about the model and the theorem that gives it, and its CWE and OWASP ASVS identifiers. The code that turns it into requests is in `src/plan.rs`, so adding a law means writing both.
