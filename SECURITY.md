# Security

## Reporting a problem in pruv

Please report it privately through [GitHub's security advisories](https://github.com/zaghadon/pruv/security/advisories/new), not in a public issue. Only the latest release gets fixes.

Worth reporting:

- `pruv scan` running code from the app it reads. It should only parse files.
- `pruv check` sending requests to another machine without `--allow-remote`.
- Test users' passwords ending up in `pruv.json`, `pruv-report.json` or the output.

A check that says `held` when the app is broken is a serious bug, but not a secret. Please [open an issue](https://github.com/zaghadon/pruv/issues/new/choose) for it.

## Problems pruv finds in an app

Those belong to that app. Report them to its maintainers, privately. Only run `pruv check` against apps you own or have permission to test.

## What pruv does on your machine

`pruv scan` and `pruv compile` read source files and write `pruv.json` and the tests. `pruv check` also runs the app: it starts PHPUnit inside a Laravel app, or sends requests to a running Next.js app. Check only code you would be willing to run.
