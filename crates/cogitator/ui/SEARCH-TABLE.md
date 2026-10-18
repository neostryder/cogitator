# Search table

`<cab-search-table>` receives `columns`, `rows`, and `presets` as JavaScript properties. A column has a `key` and `label`. Rows are plain objects. Presets contain `id`, `label`, `query`, `filters`, `sort`, `columns`, and `builtin`; a preset may also use `window` to select rows that include a named window. The optional `detail(row, anchor)` callback opens row details. The semantic hook accepts a query and rows and returns a promise of scores.

The query grammar uses plain words for included terms, a leading minus for excluded terms, double quotes for exact phrases, and `field:value` for field filters. Numeric fields support `<`, `<=`, `>`, and `>=`; size values accept byte units.

Every include term must match a searchable field, and no exclude term may match. Matching ignores case and accents and checks names, makers, tags, descriptions, base models, licenses, kinds, sources, alternate source names, and build names. Field filters further restrict rows. Facets combine with AND across groups and OR within a group.

Preset exports use `{"version":1,"presets":[...]}`. Import ignores unknown properties and rejects documents with an unsupported version or missing preset list.

URL state uses hash query keys `q`, `f`, `s`, `p`, and `c` for query chips, filters, sort, active preset, and hidden columns.

Keyboard map: `/` focuses search, Backspace edits the last chip when search is empty, Escape clears search and chips before closing details, `j` and `k` move row focus, Enter opens row details, and `s` opens sort choices.
