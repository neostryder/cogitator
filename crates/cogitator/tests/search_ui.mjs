import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import vm from 'node:vm';

const plain = (value) => JSON.parse(JSON.stringify(value));
const walk = (root) => root.children.flatMap((child) => [child, ...walk(child)]);
class Element {
  constructor(tag = 'cab-search-table', text = '') { this.localName = tag; this.children = []; this.attributes = new Map(); this.text = text; this.style = {}; }
  get tagName() { return this.localName.toUpperCase(); }
  get textContent() { return this.text + this.children.map((child) => child.textContent).join(''); }
  set textContent(value) { this.text = String(value); this.children = []; }
  get className() { return this.getAttribute('class') || ''; }
  set className(value) { this.setAttribute('class', value); }
  append(...nodes) { for (const value of nodes) { const node = value instanceof Element ? value : new Element('#text', String(value)); node.parent = this; this.children.push(node); } }
  replaceChildren(...nodes) { this.children = []; this.text = ''; this.append(...nodes); }
  setAttribute(key, value) { this.attributes.set(key, String(value)); }
  getAttribute(key) { return this.attributes.get(key) ?? null; }
  remove() { if (this.parent) this.parent.children = this.parent.children.filter((node) => node !== this); }
  contains(node) { return node === this || walk(this).includes(node); }
  matches(selector) { return selector.startsWith('.') ? this.className.split(' ').includes(selector.slice(1)) : selector.startsWith('[tabindex') ? this.tabIndex === 0 : selector === 'a[href]' ? this.localName === 'a' && !!this.getAttribute('href') : this.localName === selector; }
  closest(selector) { return selector.split(',').some((part) => this.matches(part.trim())) ? this : this.parent?.closest(selector); }
  querySelectorAll(selector) { return walk(this).filter((node) => selector.split(',').some((part) => node.matches(part.trim()))); }
  querySelector(selector) { return this.querySelectorAll(selector)[0] || null; }
  focus() { document.activeElement = this; }
  click() { const event = eventFor('click', this); this.onclick?.(event); emit('click', event); }
  dispatchEvent() {}
  getBoundingClientRect() { return { left: 100, right: 500, top: 120, width: 400, height: 220 }; }
}
const listeners = new Map(), storage = new Map(), definitions = new Map(), timers = new Map();
let clock = 0, timerId = 0, clipboard = '', download;
const eventFor = (key, target, extra = {}) => ({ key, target, prevented: false, preventDefault() { this.prevented = true; }, stopPropagation() {}, ...extra });
const emit = (type, event) => { for (const fn of [...(listeners.get(type) || [])]) fn(event); };
const document = {
  body: new Element('body'), activeElement: null,
  createElement: (tag) => new Element(tag),
  addEventListener(type, fn) { if (!listeners.has(type)) listeners.set(type, new Set()); listeners.get(type).add(fn); },
  removeEventListener(type, fn) { listeners.get(type)?.delete(fn); },
};
const location = { hash: '#/media/task/test?fixture=1', search: '?fixture=1', get href() { return 'http://localhost/' + this.search + this.hash; } };
const localStorage = { getItem: (key) => storage.get(key) ?? null, setItem: (key, value) => storage.set(key, value) };
const advance = (ms) => { clock += ms; for (const [id, timer] of [...timers]) if (timer.at <= clock) { timers.delete(id); timer.fn(); } };
const tick = async () => { for (let i = 0; i < 8; i++) await new Promise(setImmediate); };
const context = vm.createContext({
  HTMLElement: Element, document, location, localStorage, URLSearchParams,
  history: { replaceState: (_state, _title, hash) => { location.hash = hash; } },
  navigator: { clipboard: { writeText: async (text) => { clipboard = text; } } },
  URL: { createObjectURL: (blob) => { download = blob; return 'blob:test'; }, revokeObjectURL() {} }, Blob,
  CustomEvent: class { constructor(type, options) { this.type = type; this.detail = options.detail; } },
  customElements: { define: (tag, ctor) => definitions.set(tag, ctor) },
  matchMedia: () => ({ matches: true }), innerWidth: 1600, innerHeight: 900,
  IntersectionObserver: class {
    constructor(callback, options) { this.callback = callback; this.options = options; this.targets = []; }
    observe(target) { this.targets.push(target); }
    disconnect() { this.targets = []; }
  },
  setTimeout: (fn, delay) => { timers.set(++timerId, { fn, at: clock + delay }); return timerId; }, clearTimeout: (id) => timers.delete(id),
});
const module = new vm.SourceTextModule(await readFile(new URL('../ui/search-table.js', import.meta.url), 'utf8'), { context });
await module.link(() => { throw new Error('The component has no imports.'); });
await module.evaluate();
const S = module.namespace, T = S.SEARCH_T;
const rows = [
  { id: 'a', name: 'Caf\u00e9 art', maker: 'Ada', tags: ['line art'], description: 'hidden portrait', base_model: 'Flux', license: 'openrail', kind: 'lora', source: 'hf', downloads: 10, likes: 2, age_days: 5, size: { bytes: 4e9, build: 'Q5_K_M', fit: 'gpu' }, also: [{ name: 'Sketch source', source: 'civitai' }], windows: ['now', 'new'], window_order: { now: 2, new: 1 } },
  { id: 'b', name: 'Other model', maker: 'Bea', tags: ['anime'], description: 'landscape', kind: 'base', source: 'civitai', downloads: 100, likes: 4, age_days: 45, size: { bytes: 10e9, fit: 'split' }, windows: ['now', 'rising'], window_order: { now: 1, rising: 1 } },
  { id: 'c', name: 'Third', maker: 'Cyd', tags: ['portrait'], kind: 'lora', source: 'hf', downloads: null, age_days: 100, windows: ['rising'], window_order: { rising: 2 } },
];
assert.equal(S.parseQuery('word -anime "line art" -"oil paint" tag:"line art" age:<30 size:<=8gb downloads:>=10 likes:>1').chips.length, 9);
for (const malformed of ['"unclosed', 'tag:', '-', 'size:<wat', 'age:3gb', 'unknown:value', 'age:1.2.3', '""']) assert.ok(S.parseQuery(malformed).error, malformed);
assert.equal(S.parseQuery('').chips.length, 0);
for (const query of ['CAFE', 'ada', 'line', 'portrait', 'flux', 'openrail', 'lora', 'hf', 'sketch', 'Q5_K', 'cafe portrait kind:lora', 'age:<30 size:<8gb downloads:>=10 likes:>1', 'tag:"line art"', 'fit:gpu']) assert.ok(S.matchRow(rows[0], query), query);
for (const query of ['cafe absent', '-portrait', 'kind:base', 'age:>30', 'size:<1gb', '"broken']) assert.ok(!S.matchRow(rows[0], query), query);
assert.ok(!S.matchRow(rows[0], 'portrait', { searchAlso: [] }));
assert.ok(S.matchRow(rows[0], 'sketch lora', { searchAlso: [] }));
assert.ok(S.matchRow(rows[0], 'tag:line', { searchAlso: [] }));
assert.equal(S.whyMatched(rows[0], 'portrait').join(' '), 'Matched description: portrait.');
assert.equal(S.whyMatched(rows[0], '-absent').length, 0);
assert.ok(S.whyMatched(rows[0], 'tag:line').includes('Matched tag: line.'));
assert.equal(S.whyMatched(rows[0], 'portrait', { searchAlso: [] }).length, 0);
const facets = { source: ['hf', 'civitai'], kind: ['lora', 'base'] };
assert.deepEqual(plain(S.facetCounts(rows, [], {}, facets).source), { hf: 2, civitai: 1 });
assert.deepEqual(plain(S.facetCounts(rows, [], { source: ['hf'] }, facets).source), { hf: 2, civitai: 3 });
assert.deepEqual(plain(S.facetCounts(rows, [], { source: ['hf', 'civitai'] }, facets).source), { hf: 2, civitai: 1 });
assert.equal(S.facetCounts(rows, 'portrait', { kind: ['lora'] }, facets).source.civitai, 0);
assert.equal(S.facetCounts(rows, [], { source: ['hf'], kind: ['lora'] }, facets).source.civitai, 2);
assert.deepEqual(plain(S.sortRows(rows, { key: 'downloads', dir: 'desc' }).map((r) => r.id)), ['b', 'a', 'c']);
assert.deepEqual(plain(S.sortRows(rows, { key: 'server_order', dir: 'asc' }).map((r) => r.id)), ['a', 'b', 'c']);
assert.deepEqual(plain(S.applyPreset(rows, { window: 'now', sort: { key: 'window_order', dir: 'asc' } }).map((r) => r.id)), ['b', 'a']);
assert.deepEqual(plain(S.applyPreset(rows, { window: 'all', query: S.parseQuery('portrait').chips, filters: { source: ['hf'] }, sort: { key: 'downloads', dir: 'desc' } }, facets).map((r) => r.id)), ['a', 'c']);
const user = { id: 'mine', label: 'Mine', query: plain(S.parseQuery('cafe').chips), filters: { source: ['hf'], $searchAlso: ['tag'] }, sort: { key: 'downloads', dir: 'desc' }, columns: ['name', 'downloads'], window: 'all', builtin: false, pinned: true };
const exported = S.exportPresets([user, { ...user, id: 'builtin', builtin: true }]);
assert.deepEqual(plain(S.importPresets(exported)), [user]);
const unknown = S.importPresets({ version: 1, extra: 'ignored', presets: [{ ...user, extra: 2, query: [{ ...user.query[0], extra: 3 }], sort: { ...user.sort, extra: 4 } }] });
assert.ok(!('extra' in unknown[0]) && !('extra' in unknown[0].query[0]) && !('extra' in unknown[0].sort));
for (const value of ['bad json', '{}', { version: 2, presets: [] }, { version: 1, presets: [{ ...user, query: [{}] }] }, { version: 1, presets: [{ ...user, filters: [] }] }, { version: 1, presets: [{ ...user, sort: { key: 'name', dir: 'up' } }] }, { version: 1, presets: [{ ...user, columns: [1] }] }, { version: 1, presets: [{ ...user, builtin: true }] }, { version: 1, presets: [user, user] }]) assert.throws(() => S.importPresets(value));
const state = { query: user.query, filters: user.filters, sort: user.sort, preset: user.id, hiddenColumns: ['likes'], columns: ['downloads', 'name'], window: 'all' };
assert.deepEqual(plain(S.decodeUrlState(S.encodeUrlState(state))), state);
assert.deepEqual(plain(S.decodeUrlState('?q={&f=[]&s=1&c={}')), { query: [], filters: {}, sort: null, preset: '', hiddenColumns: [] });

function makeTable(extra = {}) {
  location.hash = '#/media/task/test?fixture=1';
  const table = new S.CabSearchTable();
  Object.assign(table, { rows, columns: [{ key: 'name', label: T.model }, { key: 'maker', label: 'Maker' }, { key: 'downloads', label: T.downloads }], presets: [{ id: 'now', label: T.trending, window: 'now', sort: { key: 'window_order', dir: 'asc' } }, { id: 'all', label: T.all, window: 'all', sort: { key: 'downloads', dir: 'desc' } }], ...extra });
  table.connectedCallback(); return table;
}
const buttons = (root, label) => root.querySelectorAll('button').filter((node) => node.textContent === label);
const press = (table, key, extra = {}) => { const event = eventFor(key, table.searchInput, extra); table.searchInput.onkeydown(event); return event; };
const add = (table, text) => { table.searchInput.value = text; press(table, 'Enter'); };
let table = makeTable();
assert.equal(table.rowElements[0].textContent.includes('Other model'), true);
add(table, 'cafe'); assert.equal(table.query.length, 1); assert.equal(table.rowElements.length, 1);
assert.equal(table.querySelector('mark').textContent, 'Caf\u00e9');
buttons(table, T.removeGlyph)[0].click(); assert.equal(table.query.length, 0);
add(table, '"line art"'); table.querySelector('.st-chip').children[0].click(); assert.equal(table.query.length, 0); assert.equal(table.searchInput.value, '"line art"');
press(table, 'Enter'); table.searchInput.value = ''; press(table, 'Backspace'); assert.equal(table.query.length, 0); assert.equal(table.searchInput.value, '"line art"');
press(table, 'Escape'); assert.equal(table.searchInput.value, '');
add(table, 'cafe'); press(table, 'Escape'); assert.equal(table.query.length, 0);
buttons(table, T.all)[0].click(); assert.equal(table.window, 'all'); assert.equal(table.rowElements.length, 3);
buttons(table.querySelector('thead'), T.downloads)[0].click(); assert.equal(table.sort.dir, 'asc');
buttons(table.querySelector('thead'), T.downloads)[0].click(); assert.equal(table.sort.dir, 'desc');
buttons(table.querySelector('thead'), T.downloads)[0].click(); assert.equal(table.sort.dir, 'desc'); assert.equal(table.headerCycle, null);
buttons(table.querySelector('thead'), T.model)[0].click(); assert.equal(table.sort.dir, 'asc'); assert.equal(table.querySelector('th').getAttribute('aria-sort'), 'ascending');
buttons(table.querySelector('thead'), T.model)[0].click(); assert.equal(table.sort.dir, 'desc');
buttons(table.querySelector('thead'), T.model)[0].click(); assert.equal(table.sort.key, 'downloads');
assert.ok(!buttons(table, T.rename).length && !buttons(table, T.delete).length);
add(table, 'portrait'); buttons(table, T.save)[0].click(); table.nameInput.value = 'Portraits'; buttons(table, T.saveName)[0].click();
const id = table.activePreset; assert.equal(table.preset().label, 'Portraits'); assert.equal(table.preset().builtin, false);
buttons(table, T.pin)[0].click(); assert.equal(table.querySelector('.st-tabs').children[0].textContent, 'Portraits');
buttons(table, T.rename)[0].click(); table.nameInput.value = 'Study'; buttons(table, T.saveName)[0].click(); assert.equal(table.preset().label, 'Study');
add(table, 'cafe'); assert.ok(table.querySelector('.st-modified')); buttons(table, T.reset)[0].click(); assert.equal(table.query.length, 1);
add(table, 'cafe'); buttons(table, T.saveChanges)[0].click(); assert.equal(table.preset().query.length, 2); assert.ok(!table.querySelector('.st-modified'));
buttons(table, T.all)[0].click(); assert.equal(table.query.length, 0); buttons(table, 'Study')[0].click(); assert.equal(table.query.length, 2);
buttons(table, T.duplicate)[0].click(); table.nameInput.value = 'Copy'; buttons(table, T.saveName)[0].click(); assert.notEqual(table.activePreset, id); assert.equal(table.query.length, 2);
buttons(table, T.delete)[0].click(); assert.equal(table.presets.filter((p) => !p.builtin).length, 1);
buttons(table, 'Study')[0].click(); buttons(table, T.columns)[0].click();
let menu = table.querySelector('.st-columns'); menu.children[0].querySelectorAll('button')[1].click(); assert.equal(table.visibleColumns[0], 'maker');
menu = table.querySelector('.st-columns'); let checkbox = menu.children[0].querySelector('input'); checkbox.checked = false; checkbox.onchange(); assert.ok(!table.visibleColumns.includes('maker'));
buttons(table, T.saveChanges)[0].click(); assert.deepEqual(plain(table.preset().columns), ['name', 'downloads']);
await buttons(table, T.copyLink)[0].onclick(); assert.ok(clipboard.includes('fixture=1') && clipboard.includes('q='));
const hash = location.hash; const restored = new S.CabSearchTable(); Object.assign(restored, { rows, columns: table.columns, presets: table.presets.filter((p) => p.builtin) }); restored.connectedCallback();
assert.equal(location.hash, hash); assert.equal(restored.activePreset, id); assert.equal(restored.query.length, 2); assert.deepEqual(plain(restored.visibleColumns), ['name', 'downloads']); restored.disconnectedCallback();
const stored = makeTable(); assert.equal(stored.activePreset, id); assert.equal(stored.query.length, 2); assert.deepEqual(plain(stored.visibleColumns), ['name', 'downloads']); stored.disconnectedCallback();
buttons(table, T.download)[0].click(); assert.equal(S.importPresets(await download.text()).length, 1);
let file = table.querySelectorAll('input').find((node) => node.type === 'file'); file.files = [{ text: async () => exported }]; await file.onchange(); assert.ok(table.textContent.includes(T.imported));
file = table.querySelectorAll('input').find((node) => node.type === 'file'); file.files = [{ text: async () => 'bad' }]; await file.onchange(); assert.ok(table.textContent.includes(T.badFile));
table.disconnectedCallback(); storage.clear();

table = makeTable({ detail: () => { const root = new Element('section'), link = new Element('a'); link.setAttribute('href', '/source'); root.append(link); return root; } });
const anchor = table.rowElements[0]; anchor.click(); let dialog = document.body.querySelector('.st-dialog'); assert.ok(dialog); assert.equal(document.activeElement, dialog); assert.equal(dialog.style.left, '512px');
const close = dialog.querySelector('button'), link = dialog.querySelector('a'); close.focus(); emit('keydown', eventFor('Tab', close, { shiftKey: true })); assert.equal(document.activeElement, link);
emit('keydown', eventFor('Tab', link)); assert.equal(document.activeElement, close);
emit('keydown', eventFor('Escape', close)); assert.ok(!document.body.querySelector('.st-dialog')); assert.equal(document.activeElement, anchor);
anchor.click(); emit('click', eventFor('click', document.body)); assert.ok(!document.body.querySelector('.st-dialog'));
anchor.onkeydown(eventFor('Enter', anchor)); assert.ok(document.body.querySelector('.st-dialog')); table.closeDetail();
const slash = eventFor('/', document.body); emit('keydown', slash); assert.equal(document.activeElement, table.searchInput);
const elsewhere = new Element('input'); elsewhere.focus(); emit('keydown', eventFor('/', elsewhere)); assert.equal(document.activeElement, elsewhere);
emit('keydown', eventFor('j', document.body)); assert.equal(document.activeElement, table.rowElements[0]); emit('keydown', eventFor('j', document.activeElement)); assert.equal(document.activeElement, table.rowElements[1]); emit('keydown', eventFor('k', document.activeElement)); assert.equal(document.activeElement, table.rowElements[0]);
emit('keydown', eventFor('s', document.body)); assert.ok(table.querySelector('.st-sort')); table.disconnectedCallback();

const originalGet = localStorage.getItem, originalSet = localStorage.setItem;
localStorage.getItem = () => { throw new Error('blocked'); }; localStorage.setItem = () => { throw new Error('blocked'); };
table = makeTable(); add(table, 'cafe'); buttons(table, T.save)[0].click(); table.nameInput.value = 'Memory only'; buttons(table, T.saveName)[0].click(); assert.equal(table.preset().label, 'Memory only'); table.disconnectedCallback();
localStorage.getItem = originalGet; localStorage.setItem = originalSet; storage.clear();

let calls = 0;
table = makeTable({ activePreset: 'all', semanticHook: async () => { calls++; return { available: true, scores: { a: 0.31, b: 0.8, c: 0.29 } }; } });
table.searchInput.value = 'unseen'; table.searchInput.oninput(); advance(149); await tick(); assert.equal(calls, 0); advance(1); await tick();
assert.equal(calls, 1); assert.ok(table.textContent.includes(T.approximate)); assert.equal(table.rowElements.length, 2); assert.ok(table.rowElements[0].textContent.includes('Other model')); assert.equal(table.why(rows[0])[0], T.approximateWhy);
table.render(); await tick(); assert.equal(calls, 1); buttons(table, T.hideApproximate)[0].click(); assert.equal(table.rowElements.length, 0); assert.ok(table.textContent.includes(T.empty));
press(table, 'Escape'); add(table, 'unseen'); await tick(); assert.equal(calls, 1); table.disconnectedCallback(); storage.clear();
table = makeTable({ query: S.parseQuery('unseen').chips, semanticHook: async () => ({ available: false, scores: {} }) }); await tick(); assert.ok(table.textContent.includes(T.empty)); assert.ok(!table.textContent.includes(T.approximate)); table.disconnectedCallback();
let resolve;
table = makeTable({ query: S.parseQuery('unseen').chips, semanticHook: () => new Promise((done) => { resolve = done; }) }); await tick(); press(table, 'Escape'); add(table, 'cafe'); resolve({ available: true, scores: { b: 0.99 } }); await tick(); assert.equal(table.rowElements.length, 1); assert.ok(table.rowElements[0].textContent.includes('Caf\u00e9')); assert.ok(!table.textContent.includes(T.approximate)); table.disconnectedCallback();
storage.clear();
const catalogRows = [rows[0], { ...rows[1], size: { bytes: 120e9, fit: 'no' } }, rows[2]];
const catalogOptions = [];
let pageCalls = 0;
table = makeTable({
  rows: catalogRows, activePreset: 'all', nextCursor: 'page-2', catalogHidden: 9, catalogSort: 'best', catalogFloors: true, catalogFold: true,
  presets: [{ id: 'all', label: T.all, window: 'all', sort: { key: 'server_order', dir: 'asc' }, filters: { fit: ['gpu', 'split', 'cpu', 'unknown'] } }],
  facets: [{ key: 'fit', label: T.facetFit, values: ['gpu', 'split', 'cpu', 'no', 'unknown'].map((value) => ({ value })) }],
  oncatalogoptions: (options) => catalogOptions.push(options),
  onloadmore: () => { pageCalls++; table.catalogMoreLoading = true; table.render(); },
});
assert.ok(table.textContent.includes(T.loadedMatchMore(2, 3)));
assert.ok(!table.rowElements.some((row) => row.getAttribute('data-row-id') === 'b'));
assert.ok(table.rowElements.some((row) => row.getAttribute('data-row-id') === 'c'));
buttons(table, T.wontFit(1))[0].click();
assert.equal(table.rowElements.length, 3);
assert.ok(table.textContent.includes(T.loadedMore(3)));
buttons(table, T.wontFit(1))[0].click();
assert.equal(table.rowElements.length, 2);
table.searchInput.focus();
const pageObserver = table.pageObserver, pageSentinel = pageObserver.targets[0];
assert.equal(pageObserver.options.rootMargin, '400px');
pageObserver.callback([{ target: pageSentinel, isIntersecting: true }]);
assert.equal(pageCalls, 1);
assert.ok(table.textContent.includes(T.loadingMore));
assert.equal(document.activeElement, table.searchInput);
assert.equal(pageObserver.targets.length, 0);
table.catalogMoreLoading = false;
table.nextCursor = null;
table.rows = [...catalogRows, { ...rows[2], id: 'd', name: 'Fourth' }];
table.render();
assert.deepEqual(plain(table.rowElements.map((row) => row.getAttribute('data-row-id'))), ['a', 'c', 'd']);
assert.ok(table.textContent.includes(T.loadedMatchEnd(3, 4)));
assert.equal(document.activeElement, table.searchInput);
table.filters.fit = []; table.render();
assert.ok(table.textContent.includes(T.loadedEnd(4)));
table.sortColumn('downloads');
const catalogSelect = table.querySelector('select'); catalogSelect.value = 'new'; catalogSelect.onchange();
assert.deepEqual(plain(catalogOptions.at(-1)), { sort: 'new' });
assert.equal(table.sort.key, 'server_order');
assert.equal(table.headerCycle, null);
assert.deepEqual(plain(table.rowElements.map((row) => row.getAttribute('data-row-id'))), ['a', 'b', 'c', 'd']);
buttons(table, T.hiddenFloors(9))[0].click(); assert.deepEqual(plain(catalogOptions.at(-1)), { floors: false });
buttons(table, T.hiddenFloors(9))[0].click(); assert.deepEqual(plain(catalogOptions.at(-1)), { floors: true });
buttons(table, T.separateQuants)[0].click(); assert.deepEqual(plain(catalogOptions.at(-1)), { fold: false });
buttons(table, T.separateQuants)[0].click(); assert.deepEqual(plain(catalogOptions.at(-1)), { fold: true });
table.disconnectedCallback();
assert.equal(T.loadedMore(150), '150 loaded, more available.');
assert.equal(T.loadedEnd(150), '150 loaded. End of results.');
assert.equal(T.loadedMatchMore(12, 150), '12 of 150 loaded match, more available.');
assert.equal(T.loadedMatchEnd(12, 150), '12 of 150 loaded match. End of results.');
console.log('Search checks passed: parsing, matching, reasons, facets, sorting, presets, JSON, URL state, controls, keyboard, dialog focus, debounce, approximate results, catalog summaries, paging controls, and fit chips.');
