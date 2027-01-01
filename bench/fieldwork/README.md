# Fieldwork

A Laravel app for testing pruv: teams, work orders, notes and charges. It keeps
teams apart with a global scope, and uses route model binding, form requests,
API resources with camelCase keys, a backed enum, a service class, nested
resource routes, and a child table (`notes`) without a tenant column.

Only the application's own files are here. `node bench/mutants.mjs fieldwork`
puts them on a fresh Laravel install, then breaks one guard at a time and
requires exactly the matching checks to fail. All credentials are test values.
