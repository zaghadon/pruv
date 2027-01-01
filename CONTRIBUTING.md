# Contributing

## What helps most

**A fact the scan got wrong.** Run `pruv scan` on your app and compare `pruv.json` with the code. If a route, owner, tenant key or state is wrong or missing, [open an issue](https://github.com/zaghadon/pruv/issues/new/choose) with a few lines of source that show the pattern. Please rewrite them with made-up names: don't paste code you can't share, and never paste real credentials or customer data.

The worst bug pruv can have is a check that says `held`, or a law that comes out `proved`, when the app is broken. Those come first.

## Build and test

You need Rust 1.90 or newer and a C compiler.

```bash
cargo test
```

```bash
cargo fmt --check && cargo clippy --all-targets -- -D warnings
```

`tests/scan.rs` scans small apps and pins what the binding and the plan must contain. A change to the scanner or the planner needs a case there.

## Benchmarks

Each benchmark takes an app that passes, breaks one guard at a time, and requires exactly the matching checks to fail. Run them after changing the scanner, the planner or a runtime.

These two need Node 22, PHP 8.3 or newer with `pdo_sqlite`, and Composer. The first run downloads a fresh Laravel install, and after that each takes a few seconds. CI runs both.

```bash
cargo build --release
```

```bash
node bench/mutants.mjs lantern
```

```bash
node bench/mutants.mjs fieldwork
```

The others use the apps in [authz-bench](https://github.com/zaghadon/authz-bench). They also need pnpm, PHP's `pdo_pgsql`, and a PostgreSQL server where your user may create databases. Clone authz-bench next to pruv, or set `AUTHZ_BENCH` to its folder:

```bash
git clone --branch v0.1.0 https://github.com/zaghadon/authz-bench ../authz-bench
```

```bash
(cd ../authz-bench/runner && pnpm install)
```

`measure.mjs` scores pruv against the bugs authz-bench labels. `mutants.mjs` removes further guards from the same apps:

```bash
node bench/measure.mjs --app laravel-eloquent
```

```bash
node bench/measure.mjs --app nextjs-prisma
```

```bash
node bench/mutants.mjs laravel
```

```bash
node bench/mutants.mjs next
```

CI runs the two Next.js ones.

### Proofs

These need [Lean](https://lean-lang.org/install), on the path or named by `PRUV_LEAN`.

```bash
cd lean && lake build
```

```bash
node bench/proofs.mjs
```

```bash
node bench/races.mjs
```

The first checks the library. The second plants every fault in the source and requires that no broken law is still proved; it reads source only. The third tries a race that Lean finds on a running Laravel app.

A change to what a proof may rest on needs a case in `tests/prove.rs`: the guard as it should be, and a version that looks fine and isn't.

## Pull requests

- Keep each one to a single change, and say what it changes and how you checked it.
- Write commit messages as [Conventional Commits](https://www.conventionalcommits.org/), for example `fix(scan): follow upsert as a create`.
- By contributing, you agree that your work is licensed under [Apache-2.0](LICENSE).

## Releasing

1. Set `version` in `Cargo.toml`, run `cargo build` to update `Cargo.lock`, and add a section to `CHANGELOG.md`.
2. Merge that to `main` and wait for CI to pass.
3. Tag the commit and push the tag:

   ```bash
   git tag -a v0.2.0 -m "pruv 0.2.0" && git push origin v0.2.0
   ```

The release workflow refuses a tag that doesn't match `Cargo.toml` and the changelog. It tests and builds each binary, then publishes them with checksums and build attestations.
