# Lantern

A Laravel app for testing pruv: a community library where people place holds,
order copies and invite friends. It repeats, in a made-up domain, patterns that
pruv got wrong the first time it read a larger app:

- every member is their own tenant, and there is no organisation
- the work happens in action classes injected into controller methods
- ownership is checked inside controllers, not in policies
- status enums are linked by the model's casts, not by their names
- routes are spread over six files, some of them Livewire pages
- sign-in needs an extra field, and the tests use an in-memory database

`Kiosk\Visit` shares its name with a model, `ItemDirectory::refresh` shares its
name with Eloquent's, and a reward has a `role` that is no user's role. Each of
these once led to a false statement.

Only the application's own files are here. `node bench/mutants.mjs lantern` puts
them on a fresh Laravel install, then breaks one guard at a time and requires
exactly the matching check to fail. All credentials are test values.
