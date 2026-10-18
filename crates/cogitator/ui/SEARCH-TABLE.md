# Search table

`<cab-search-table>` takes its configuration as JavaScript properties. Set `columns`, `rows`, `presets`, and optionally `facets` before the element connects or before the first `render()` call.

## Inputs

- A column has a `key`, a `label`, and an optional `render(row, context)`. The context object holds `query`, `approximate`, and `why`.
- Rows are plain objects keyed by `id`. Window presets read each row's `windows` list and `window_order` map.
- A facet has a `key`, a `label`, and `values`. Each value carries `value` or `id`, a label, an optional row key, and optional bounds, where `min` is inclusive and `max` is exclusive. A value with `exact: false` selects a range.
- The optional `detail(row, anchor)` callback returns a DOM node for the details dialog. Without one, the dialog shows the row name.
- `semanticHook(query, rows)` returns a promise of `{available, scores: {id: number}}`.
- `why(row)` returns the same reasons the table shows.
- Catalog properties are `nextCursor`, `catalogLoading`, `catalogMoreLoading`, `catalogUnavailable`, `catalogSort`, `catalogFloors`, `catalogFold`, and `catalogHidden`. The `onloadmore()` callback requests a continuation, and `oncatalogoptions(options)` reloads a catalog option change.

The element fires a `presetchange` event with the selected preset in `detail`. All of the component's text lives in `SEARCH_T`.

The built-in All preset searches the task catalog across available sources. Plain included terms go to the catalog search route; field chips, excluded terms, and facets filter the loaded rows locally. The three time-window presets filter their loaded trending rows. Query, catalog order, floors, and folding changes reset the loaded catalog and cursor. Approximate matching runs over the returned catalog rows.

All pages contain up to 50 rows. An IntersectionObserver watches a sentinel after the last row against the viewport with a 400px root margin. One page request runs at a time. New rows append in server order, and a null next cursor stops paging. Responses for an earlier query or catalog option state are discarded. Appends preserve the table element and search focus.

The summary reports loaded rows without a catalog total: "N loaded, more available." or "N loaded. End of results." Local filters change this to "N of M loaded match, more available." or "N of M loaded match. End of results." A pending continuation displays "Loading more...".

The Catalog order select offers Best first, Most downloaded, Top rated, and Newest. These map to best, downloads, likes, and new on the server. A selection clears local column sorting and restores the server_order sort key. Column headers sort only loaded rows.

All alone shows Hidden: low activity N, Won't fit N, and Show quants as separate rows chips. The low activity chip toggles floors and reloads. The quant chip toggles folding and reloads. The fit chip uses the Fit facet and initially excludes known no fits; unsized rows stay visible. Its count covers loaded rows and updates as sizes arrive.

A folded parent displays a +N quants badge beside its name. The detail dialog lists names, source links, downloads, likes, and available sizes under Quantized copies.

The first search collapses the task pick card to its name and a Show picks button. Clearing all text and chips restores the card. Catalog rows show an unknown size until the sizes route returns a result. The first 24 catalog rows load sizes immediately, and visible unsized rows load in batches of at most 20.

## Query chips

In the chip grammar, a plain word is an included term and a leading minus marks an excluded one. Double quotes make an exact phrase, and `field:value` filters on a field. Examples are `portrait`, `-anime`, `"line art"`, `-"oil paint"`, and `tag:"pixel art"`.

The fields are `kind`, `source`, `maker`, `tag`, `base`, `license`, `fit`, `age`, `size`, `downloads`, and `likes`. Numeric fields take `<`, `<=`, `>`, `>=`, or `=`, and a value with no comparison means equality. Age is counted in days. Size takes decimal units (`b`, `kb`, `mb`, `gb`, or `tb`) and defaults to bytes.

Enter commits the input. A space commits a term once it is complete, but a space inside an unfinished quote stays part of the input. A short message appears for an empty operand, an unknown field, a malformed comparison, or an unfinished quote. Results update 150 ms after typing.

## Matching

A row matches when every include term matches one of its searchable fields and no exclude term matches any of them. Matching ignores case and accents and accepts substrings, word starts included.

Names, makers, kinds, sources, alternate source names, and build names are always searchable. Tags, descriptions, base models, and licenses are searchable by default, and each has its own toggle. An explicit field chip still works when its toggle is off.

Visible names and makers are built from text nodes, with `mark` elements around the matching pieces. A row's reasons list the fields that matched.

Facets combine with AND across groups and OR within a group. An inactive chip shows how many results there would be with its value added to that group. An active chip shows the results for its own value. Counts take the query, the preset window, and the other groups into account. A chip with a zero count can still be clicked.

## Approximate matches

Exact matches keep the selected sort. The optional hook runs only when there are no exact results and at least one plain include term matches no eligible row. It runs once per distinct joined include query, for up to 200 rows.

Field filters, excluded terms, window membership, and facets still restrict approximate results. Rows with a cached score of at least `APPROXIMATE_MIN_SCORE` (0.30) sort best first. The approximate note and each row's reason show that the results are approximate. Hide approximate matches goes back to the empty state, and an unavailable or rejected hook shows the empty state too. A response for a query that is no longer active leaves the current results unchanged.

## Presets

A preset is `{id, label, query, filters, sort, columns, builtin}`, with optional `window` and `pinned`.

- `query` is a list of `{type, value, phrase}` chips. Field chips also carry `field`.
- `filters` maps facet keys to lists of strings. `$searchAlso` holds the hidden fields that are turned on.
- `sort` is `{key, dir}` with `dir` set to `asc` or `desc`. A null sort means the downloads default. With the `window_order` key, rows follow the selected window's order. The `server_order` key preserves input order.
- `columns` is the ordered list of visible column keys.

Clicking a column header cycles through ascending, descending, and preset order. The Columns menu shows or hides columns with checkboxes and reorders them with up and down buttons.

Built-in presets cannot be renamed or deleted. Pinned user presets come before the other tabs. Saving, renaming, and duplicating a view all happen in an inline name field.

A dot marks a modified view. Reset brings back the saved state, and Save changes writes the current state into a user preset. On a built-in, Save changes opens the inline name field so the view can be saved as a user view.

User presets and the active preset id are kept in localStorage under `cab.search.<hash path>`. If storage is blocked or holds malformed data, the controls keep working in memory. No server stores presets.

## Import and export

An export is `{"version":1,"presets":[...]}` and contains user presets only. Download views as JSON writes every user view to one file. Import views from JSON reads a local file and reports an invalid file inline.

Import validates the whole document:

- Unknown preset, chip, and sort properties are dropped.
- Duplicate ids and malformed state are rejected.
- Up to 200 presets are accepted, and each name must be 1 to 100 characters long.
- An imported id that collides with an existing one gets a new id.

## URL state

The view state is stored in hash query keys.

| Key | Holds |
| --- | --- |
| `q` | query chips, as JSON |
| `f` | filters, as JSON |
| `s` | sort, as JSON |
| `p` | active preset id |
| `c` | hidden column keys, as JSON |
| `o` | ordered visible columns (optional) |
| `w` | window membership (optional) |

With `w` present, a shared user view works without the sender's local presets. State is restored at initialization, and a malformed value falls back to an empty default. URL state takes precedence over localStorage. Each change replaces the current history entry, and Copy link copies the full address. A `fixture=1` parameter in the hash or the page query is left intact.

## Keyboard

| Key | Action |
| --- | --- |
| `/` | Focus search, unless another editable control has focus |
| Enter or space | Commit complete input |
| Backspace | Edit the last chip when the input is empty |
| Escape in search | Clear the input, then the chips, then the details |
| `j`, `k` | Move row focus |
| Enter on a row | Open details |
| `s` | Open sort choices |
| Escape in a dialog | Close the dialog |
| Tab, Shift+Tab | Cycle focus inside the dialog |

Clicking a chip's body edits it, and its remove button deletes it. Links and action controls keep their own behavior.

## Dialog and layout

Opening the dialog moves focus inside it, and closing it returns focus to its row. A click outside closes it. On wide screens with a pointer, the card is anchored near the row. Narrow screens center it, and touch screens show it as a bottom sheet.

The table scrolls inside its own container. Tabs scroll horizontally, and facets wrap. Controls have 44px targets, and nothing animates when reduced motion is on.

## Tests

`node --experimental-vm-modules crates/cogitator/tests/search_ui.mjs` runs the pure logic and DOM event checks. The task integration checks live in `media_ui.mjs`. Layout in a real browser is outside what the Node harness covers.
