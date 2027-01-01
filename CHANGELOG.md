# Changelog

Notable changes to pruv. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/). Until 1.0, a minor version may change the format of `pruv.json`.

## [Unreleased]

- **`pruv prove`** writes a model of the app in Lean, with a theorem for each law on each route, and has Lean check it. Where a law does not follow, it shows the steps that break it, including races that no test tries. It needs Lean. See [docs/proofs.md](docs/proofs.md).
- **`pruv verify`** proves the laws, runs the checks, and puts both on one record, `pruv-manifest.json`.
- **`vouch`** on a route in `pruv.json` stands in for a guard that the scan cannot see.
- The scan takes final states from a method such as `isFinal()` on the status enum, where there is one.
- The scan reads what a global scope does, follows `withoutGlobalScopes`, and no longer takes `where('status', '!=', 'void')` for a route that accepts `void`.

## [0.2.0] - 2027-01-01

The first public release.

- **Four laws:** tenant isolation, object ownership, idempotent effects, and final states that stay final. `pruv laws` shows each one, with its CWE and OWASP ASVS identifiers and what it does not show.
- **Two stacks:** Next.js (App Router, Prisma) and Laravel (Eloquent).
- **`pruv scan`** reads the source and writes the facts the laws need to `pruv.json`, for you to correct and commit.
- **`pruv check`** writes the tests, runs them in `node:test` or PHPUnit, and reports what held, what broke and what it could not check. Exit codes make it usable in CI.
- **`pruv compile`** writes the tests without running them. They run without pruv.

pruv is young: read [how far to trust it](https://github.com/zaghadon/pruv#how-far-to-trust-it) before you rely on a clean result.

### Binaries

macOS and Linux, for Intel and ARM. The Linux ones are static and need no particular libc. `SHA256SUMS` lists the checksums. To check that a download was built from this repository:

```bash
gh attestation verify pruv-aarch64-apple-darwin.tar.gz --repo zaghadon/pruv
```

The macOS binaries are not notarized by Apple. Downloaded with a browser, macOS will refuse to open them. Downloaded with `curl`, as in the README, they run.

[0.2.0]: https://github.com/zaghadon/pruv/releases/tag/v0.2.0
