import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import vm from 'node:vm';

class Element {
  constructor(tag = 'element', text = '') {
    this.localName = tag;
    this.nodeType = tag === '#text' ? 3 : 1;
    this.attributes = new Map();
    this.children = [];
    this.listeners = {};
    this.dataset = {};
    this.text = text;
    this.style = {};
    this.classList = { toggle: (name, on) => {
      const names = new Set(this.className.split(' ').filter(Boolean));
      if (on ?? !names.has(name)) names.add(name); else names.delete(name);
      this.className = [...names].join(' ');
    } };
  }
  get className() { return this.getAttribute('class') || ''; }
  set className(value) { this.setAttribute('class', value); }
  get textContent() { return this.text + this.children.map((child) => child.textContent).join(''); }
  set textContent(value) { this.children = []; this.text = String(value); }
  get firstElementChild() { return this.children.find((child) => child.nodeType === 1); }
  setAttribute(key, value) { this.attributes.set(key, String(value)); }
  getAttribute(key) { return this.attributes.get(key) ?? null; }
  removeAttribute(key) { this.attributes.delete(key); }
  addEventListener(name, fn) { (this.listeners[name] ??= []).push(fn); }
  dispatchEvent(event) { for (const fn of this.listeners[event.type] || []) fn(event); return true; }
  append(...children) {
    for (const child of children) {
      const node = child instanceof Element ? child : new Element('#text', String(child));
      node.parent = this;
      this.children.push(node);
    }
  }
  replaceChildren(...children) { this.children = []; this.text = ''; this.append(...children); }
  remove() { if (this.parent) this.parent.children = this.parent.children.filter((child) => child !== this); }
  contains(node) { return node === this || find(this, (child) => child === node).length > 0; }
  querySelectorAll(selector) {
    return find(this, (node) => selector.startsWith('.') ? node.className.split(' ').includes(selector.slice(1)) : node.localName === selector);
  }
  querySelector(selector) { return this.querySelectorAll(selector)[0] || null; }
  click() { const event = { target: this, preventDefault() {} }; this.onclick?.(event); for (const fn of this.listeners.click || []) fn(event); }
  scrollIntoView() {}
  focus() { document.activeElement = this; }
}

function find(root, predicate) {
  return root.children.flatMap((child) => [...(predicate(child) ? [child] : []), ...find(child, predicate)]);
}

const definitions = new Map();
const storage = new Map();
const location = { hash: '#/media?fixture=1', search: '' };
const body = new Element('body');
const document = {
  body, documentElement: new Element('html'), addEventListener() {},
  createElement(tag) {
    const Constructor = definitions.get(tag);
    const element = Constructor ? new Constructor() : new Element(tag);
    element.localName = tag;
    return element;
  },
  createElementNS: (ns, tag) => new Element(tag),
  createTextNode: (text) => new Element('#text', text),
  querySelector: (selector) => body.querySelector(selector),
};
const localStorage = { getItem: (key) => storage.get(key) ?? null, setItem: (key, value) => storage.set(key, value), removeItem: (key) => storage.delete(key) };
let respond = () => new Response('{}', { status: 404 });
const requests = [];
const observers = [];
const context = vm.createContext({
  HTMLElement: Element, document, location, localStorage, sessionStorage: localStorage,
  customElements: { define: (tag, Constructor) => definitions.set(tag, Constructor) },
  matchMedia: () => ({ matches: true, addEventListener() {} }),
  IntersectionObserver: class {
    constructor(callback, options) { this.callback = callback; this.options = options; this.targets = []; observers.push(this); }
    observe(target) { this.targets.push(target); }
    unobserve(target) { this.targets = this.targets.filter((node) => node !== target); }
    disconnect() { this.targets = []; }
    trigger() { this.callback(this.targets.map((target) => ({ target, isIntersecting: true }))); }
  },
  window: { scrollY: 0, scrollTo() {} }, history: { replaceState() {} },
  requestAnimationFrame: (fn) => fn(),
  URLSearchParams, URL, EventTarget, Event, CustomEvent, AbortController, setTimeout: () => 0, clearTimeout() {},
  fetch: async (path, opts) => { requests.push({ path, opts }); return respond(path); },
});
const modules = new Map();
async function load(path) {
  if (modules.has(path)) return modules.get(path);
  const source = await readFile(new URL('../' + path, import.meta.url), 'utf8');
  const module = new vm.SourceTextModule(source, { context, identifier: path, importModuleDynamically: async () => {
    const inert = new vm.SyntheticModule([], () => {}, { context });
    await inert.link(() => {});
    await inert.evaluate();
    return inert;
  } });
  modules.set(path, module);
  await module.link((specifier) => load(specifier.replace(/^\//, '')));
  return module;
}
const cabinet = await load('ui/cabinet.js');
await cabinet.evaluate();
const media = await load('ui/media.js');
await media.evaluate();
const search = modules.get('ui/search-table.js').namespace;
const modelpage = await load('ui/modelpage.js');
await modelpage.evaluate();
const fixtures = modules.get('ui/fixtures.js').namespace;
const T = fixtures.MEDIA_T;
const json = (value) => new Response(JSON.stringify(value));
const settle = async () => { for (let i = 0; i < 30; i++) await new Promise(setImmediate); };
async function render(tag, hash) {
  location.hash = hash;
  const element = document.createElement(tag);
  element.connectedCallback();
  await settle();
  return element;
}
const links = (root) => find(root, (node) => node.localName === 'a');
const buttons = (root, label) => find(root, (node) => node.localName === 'button' && node.textContent === label);

assert.equal(fixtures.FIXTURE_TASKS.tasks.length, 10);
assert.equal(fixtures.FIXTURE_PICKS.version, 1);
const demoRows = fixtures.FIXTURE_TRENDING['make-picture'].now.items;
assert.ok(demoRows.length >= 30);
assert.equal(new Set(demoRows.map((row) => row.source)).size, 2);
assert.equal(new Set(demoRows.map((row) => row.size?.fit).filter(Boolean)).size, 5);
assert.ok(demoRows.some((row) => row.also.length && row.tags?.length && row.base_model));
assert.ok(demoRows.some((row) => row.license && row.description));
assert.equal(fixtures.FIXTURE_SEARCH['make-picture']('').items.length, 50);
assert.ok(new Set(fixtures.FIXTURE_SEARCH['make-picture']('').items.map((row) => row.source)).size === 2);
assert.ok(fixtures.FIXTURE_SEARCH['make-picture']('').items.some((row) => row.also.length));
const fixturePages = [];
let fixtureCursor;
do {
  const page = fixtures.FIXTURE_SEARCH['make-picture']('', { cursor: fixtureCursor });
  fixturePages.push(page); fixtureCursor = page.next_cursor;
} while (fixtureCursor);
assert.equal(fixturePages.length, 4);
const fixtureRows = fixturePages.flatMap((page) => page.items);
assert.ok(fixtureRows.length > 150);
assert.equal(new Set(fixtureRows.map((row) => row.id)).size, fixtureRows.length);
assert.ok(fixtureRows.some((row) => row.folded.length === 3));
assert.ok(Object.values(fixtures.FIXTURE_SIZES.sizes).some((size) => size?.fit === 'no'));
assert.ok(fixturePages[0].hidden.floors > 0);
assert.equal(fixtures.FIXTURE_SEARCH['make-picture']('', { floors: false }).hidden.floors, 0);
assert.ok(fixtures.FIXTURE_SEARCH['make-picture']('', { fold: false }).items.every((row) => !row.folded.length));
for (const [sort, key] of [['downloads', 'downloads'], ['likes', 'likes'], ['new', 'age_days']]) {
  const items = fixtures.FIXTURE_SEARCH['make-picture']('', { sort }).items;
  assert.ok(items.every((row, index) => !index || (sort === 'new' ? items[index - 1][key] <= row[key] : items[index - 1][key] >= row[key])));
}
assert.ok(demoRows.some((row) => search.matchRow(row, 'pixel') && !row.name.toLowerCase().includes('pixel') && !row.maker.toLowerCase().includes('pixel')));
for (const windows of Object.values(fixtures.FIXTURE_TRENDING)) {
  assert.deepEqual(Object.keys(windows), ['now', 'rising', 'new']);
  assert.ok(Object.values(windows).every((list) => list.sources.huggingface === 'ok'));
  assert.ok(windows.now.items.every((item) => item.week_rank != null));
  assert.ok(windows.rising.items.every((item) => item.age_days > 30 && item.downloads > 0 && item.month_rank != null));
  assert.ok(windows.new.items.every((item) => item.age_days <= 30));
}
let home = await render('cab-media', '#/media?fixture=1');
const app = document.createElement('cab-app');
app.main = new Element('main');
app.tabs = new Element('nav');
app.route();
assert.equal(app.main.firstElementChild.localName, 'cab-media');
location.hash = '#/media/task/make-picture?fixture=1';
app.route();
assert.equal(app.main.firstElementChild.localName, 'cab-media-task');
location.hash = '#/media/model/owner%2Fmodel?fixture=1';
app.route();
assert.equal(app.main.firstElementChild.localName, 'cab-model');
location.hash = '#/media?fixture=1';
assert.equal(find(home, (node) => node.className.includes('media-task-link')).length, 10);
assert.equal(links(home).filter((node) => node.getAttribute('href').includes('/task/')).length, 10);
assert.ok(home.textContent.includes(T.curated));
assert.ok(home.textContent.includes(T.trendingHeadline));
assert.ok(home.textContent.includes(T.browseOnly));
assert.ok(home.textContent.includes(T.nothingLoaded));
assert.ok(home.textContent.includes(T.fixtureNote));
assert.ok(!home.textContent.includes('null'));
assert.equal(requests.length, 0);

const pickId = fixtures.FIXTURE_PICKS.tasks['make-picture'].pick.id;
const installed = { id: '0:DiffusionModels/klein.safetensors', repo: pickId.replace(/^hf:/, ''), name: 'Installed Klein', kind: 'diffusion-model', size: 7800000000, file: 'DiffusionModels/klein.safetensors', trained_words: [] };
respond = (path) => path === '/api/v1/media/models' ? json({ models: [installed] }) : new Response('{}', { status: 404 });
storage.set('cab.media.runs', 'cuda');
storage.set('cab.media.loras.' + installed.id, '["a-lora"]');
let task = await render('cab-media-task', '#/media/task/make-picture?fixture=1');
const headings = find(task, (node) => node.localName === 'h2').map((node) => node.textContent);
assert.deepEqual(headings, [T.pickTitle]);
assert.ok(task.textContent.includes(T.fixtureWhy));
assert.ok(task.textContent.includes(T.fixtureMachine));
assert.ok(task.textContent.includes(T.fixtureLicense));
assert.ok(task.textContent.includes(T.alternatives));
assert.ok(task.textContent.includes(T.newest));
assert.equal(find(task, (node) => node.localName === 'table').length, 1);
assert.equal(find(task, (node) => node.localName === 'thead')[0].children[0].children.length, 8);
const columns = find(task, (node) => node.localName === 'thead')[0].children[0].children.map((node) => node.textContent);
assert.deepEqual(columns, ['Model and maker', 'Source', 'Kind', 'Downloads', 'Size', 'Likes', 'Age', 'Action']);
assert.equal(task.textContent.split(T.sizedFor('fixture-host')).length - 1, 1);
const pickSection = find(task, (node) => node.className.includes('media-pick'))[0];
for (const size of ['7.80 GB', '5.30 GB', '300 MB']) assert.ok(pickSection.textContent.includes(size));
assert.ok(task.textContent.includes(T.sourceToken));
assert.equal(find(task, (node) => node.getAttribute('role') === 'region' && node.getAttribute('tabindex') === '0').length, 0);
buttons(task, T.useTaskModel)[0].click();
assert.equal(storage.get('cab.media.use'), installed.id);
assert.equal(storage.get('cab.media.runs'), 'cuda');
assert.equal(storage.get('cab.media.loras.' + installed.id), '["a-lora"]');
assert.ok(body.textContent.includes(T.nextJob));
const savedSetItem = localStorage.setItem;
localStorage.setItem = () => { throw new Error('blocked'); };
buttons(task, T.useTaskModel)[0].click();
assert.ok(body.textContent.includes(T.choiceFailed));
localStorage.setItem = savedSetItem;
const installedPage = await render('cab-installed-media', '#/media/installed?fixture=1');
assert.ok(installedPage.textContent.includes(installed.name));
assert.ok(find(installedPage, (node) => node.localName === 'input' && node.getAttribute('type') === 'search').length);
const installedDetail = await render('cab-model', '#/media/model/' + encodeURIComponent(installed.repo) + '?fixture=1');
assert.equal(installedDetail.mid, installed.id);
assert.ok(installedDetail.textContent.includes(installed.name));
assert.equal(installedDetail.state.applied[0], 'a-lora');

task = await render('cab-media-task', '#/media/task/edit-picture?fixture=1');
assert.ok(task.textContent.includes(T.researching));
assert.ok(!task.textContent.includes(T.sources.civitai));
task = await render('cab-media-task', '#/media/task/make-video?fixture=1');
assert.ok(task.textContent.includes(T.windowUnavailable));
assert.equal(buttons(task, T.useTaskModel).length, 0);
task = await render('cab-media-task', '#/media/task/unknown?fixture=1');
assert.ok(task.textContent.includes(T.taskMissing));
assert.ok(buttons(task, T.retry).length);

for (const [path, tag] of [['installed', 'cab-installed-media'], ['browse', 'cab-discover']]) {
  home = await render('cab-media', '#/media/' + path);
  assert.ok(find(home, (node) => node.localName === tag).length);
}
respond = () => json({ bundles: [{ model_id: installed.id, name: installed.name, family: { name: 'Klein' }, complete: false }] });
home = await render('cab-media', '#/media/families');
assert.ok(home.textContent.includes(T.partsMissing));

respond = () => new Response('{}', { status: 404 });
location.hash = '#/media';
assert.equal((await cabinet.namespace.mediaSizes([pickId])).fixture, true);
for (const window of ['now', 'rising', 'new']) {
  const fallback = await cabinet.namespace.mediaTrending('make-picture', window);
  assert.equal(fallback.fixture, true);
  assert.equal(fallback.window, window);
  assert.equal(fallback.items[0].id, fixtures.FIXTURE_TRENDING['make-picture'][window].items[0].id);
}
const catalogFixture = await cabinet.namespace.mediaSearch('make-picture', 'fixture-maker-70');
assert.equal(catalogFixture.fixture, true);
assert.equal(catalogFixture.items.length, 1);
assert.equal(catalogFixture.items[0].maker, 'fixture-maker-70');
location.search = '';
respond = () => json({ task: 'make-picture', window: 'all', items: [], sources: { huggingface: 'ok', civitai: 'ok' } });
await cabinet.namespace.mediaSearch('make-picture', 'line art');
assert.ok(requests.at(-1).path.startsWith('/api/v1/media/search?'));
assert.ok(requests.at(-1).path.includes('task=make-picture&q=line+art&limit=50&sort=best&floors=1&fold=1'));
location.search = '?fixture=1';
home = await render('cab-media', '#/media');
assert.ok(home.textContent.includes(T.fixtureNote));
location.search = '';
respond = () => new Response('{}', { status: 503 });
assert.equal(await cabinet.namespace.mediaTasks(), null);
assert.equal(await cabinet.namespace.mediaPicks(), null);
assert.equal(await cabinet.namespace.mediaSizes([pickId]), null);
const savedRespond = respond;
cabinet.namespace.setKey('fixture-key', false);
respond = () => new Response('{}', { status: 401 });
assert.equal(await cabinet.namespace.mediaSizes([pickId]), null);
assert.equal(storage.get('cab.key'), 'fixture-key');
respond = savedRespond;
assert.equal((await cabinet.namespace.mediaTrending('make-picture', 'rising')).sources.huggingface, 'error');
home = await render('cab-media', '#/media');
assert.ok(home.textContent.includes(T.nothingLoaded));
assert.ok(buttons(home, T.retry).length);

const profileName = 'Profile title <script>';
respond = (path) => {
  if (path.startsWith('/api/v1/media/tasks')) return json(fixtures.FIXTURE_TASKS);
  if (path.startsWith('/api/v1/media/picks')) return json(fixtures.FIXTURE_PICKS);
  if (path.startsWith('/api/v1/media/profile')) return json({ identity: { name: { value: profileName } } });
  if (path.startsWith('/api/v1/media/model-card')) return json({ variant: { name: 'Card title' } });
  return new Response('{}', { status: 503 });
};
home = await render('cab-media', '#/media');
assert.ok(home.textContent.includes(profileName));
const failedSizesTask = await render('cab-media-task', '#/media/task/make-picture');
const failedSizePick = find(failedSizesTask, (node) => node.className.includes('media-pick'))[0];
assert.ok(failedSizePick);
assert.ok(!failedSizePick.textContent.includes(T.fitPhrases.gpu));
assert.ok(!failedSizesTask.textContent.includes(T.fixtureNote));
assert.ok(requests.some(({ path }) => path.startsWith('/api/v1/media/sizes?ids=')));
assert.equal(find(home, (node) => node.localName === 'script').length, 0);
assert.ok(!home.textContent.includes(T.fixtureNote));
assert.ok(requests.every(({ opts }) => opts.method === 'GET'));
respond = (path) => {
  if (path.startsWith('/api/v1/media/tasks')) return json(fixtures.FIXTURE_TASKS);
  if (path.startsWith('/api/v1/media/picks')) return json({ ...fixtures.FIXTURE_PICKS, error: 'the picks file could not be read', tasks: {} });
  if (path.startsWith('/api/v1/media/trending')) return json({ items: [], sources: { huggingface: 'error', civitai: 'off' } });
  return new Response('{}', { status: 503 });
};
task = await render('cab-media-task', '#/media/task/make-picture');
assert.ok(task.textContent.includes(T.picksUnavailable));
assert.ok(task.textContent.includes(T.sourceError(T.sources.hf)));
assert.ok(!task.textContent.includes(T.sources.civitai));
assert.ok(!task.textContent.includes(T.researching));

respond = (path) => {
  if (path.startsWith('/api/v1/media/tasks')) return json(fixtures.FIXTURE_TASKS);
  if (path.startsWith('/api/v1/media/picks')) return json(fixtures.FIXTURE_PICKS);
  if (path.startsWith('/api/v1/media/trending')) {
    const primary = fixtures.FIXTURE_TRENDING['make-picture'].now.items[0];
    const secondary = primary.also[0];
    return json({ items: [{ ...primary, ...secondary, also: [primary] }], sources: { huggingface: 'ok', civitai: 'ok' } });
  }
  if (path.startsWith('/api/v1/media/search')) {
    const params = new URL('http://local' + path).searchParams;
    return json(fixtures.FIXTURE_SEARCH['make-picture'](params.get('q') || '', { cursor: params.get('cursor'), sort: params.get('sort'), floors: params.get('floors') !== '0', fold: params.get('fold') !== '0' }));
  }
  if (path.startsWith('/api/v1/media/sizes')) {
    const ids = new URL('http://local' + path).searchParams.get('ids').split(',');
    return json({ host: fixtures.FIXTURE_SIZES.host, sizes: Object.fromEntries(ids.map((id) => [id, { bytes: 1000, build: 'fixture', fit: 'unknown', builds: 1 }])) });
  }
  return new Response('{}', { status: 503 });
};
task = await render('cab-media-task', '#/media/task/make-picture');
assert.ok(!task.textContent.includes(T.sourceToken));
assert.ok(!task.textContent.includes(T.windowUnavailable));
assert.equal(find(task, (node) => node.localName === 'cab-search-table').length, 1);
assert.equal(find(task, (node) => node.localName === 'table').length, 1);
assert.ok(find(task, (node) => node.localName === 'tbody')[0].textContent.includes('FLUX.2 Klein 4B'));
const taskTable = find(task, (node) => node.localName === 'cab-search-table')[0];
const detailNode = taskTable.detail(taskTable.rows[0], null);
assert.ok(detailNode.textContent.includes(taskTable.rows[0].name));
taskTable.query = search.parseQuery('portrait').chips;
taskTable.draft = 'por';
task.drawTask();
assert.equal(find(task, (node) => node.localName === 'cab-search-table')[0], taskTable);
assert.equal(taskTable.query[0].value, 'portrait');
taskTable.searchInput.focus();
task.drawTask();
assert.equal(document.activeElement, taskTable.searchInput);
task.searchActivity(true);
assert.ok(find(task, (node) => node.className.includes('media-pick-bar')).length);
assert.ok(buttons(task, T.showPicks).length);
task.searchActivity(false);
assert.ok(find(task, (node) => node.className.includes('media-pick')).length);
const searchCallsBeforePreset = requests.filter(({ path }) => path.startsWith('/api/v1/media/search')).length;
taskTable.selectPreset('now');
assert.equal(requests.filter(({ path }) => path.startsWith('/api/v1/media/search')).length, searchCallsBeforePreset);
context.setTimeout = (fn) => { fn(); return 0; };
taskTable.query = [];
taskTable.draft = '';
taskTable.preview = [];
taskTable.selectPreset('now', false);
taskTable.lastNotifiedQuery = undefined;
taskTable.connectedCallback();
taskTable.selectPreset('all');
await settle();
assert.equal(task.catalog.items.length, 50);
assert.equal(taskTable.rows.length, 50);
const sizeRequests = requests.filter(({ path }) => path.startsWith('/api/v1/media/sizes?ids='));
const catalogSizeRequests = sizeRequests.slice(-2).map(({ path }) => new URL('http://local' + path).searchParams.get('ids').split(','));
assert.deepEqual(catalogSizeRequests.map((ids) => ids.length), [20, 4]);
assert.ok(task.catalog.items.slice(0, 24).every((row) => row.size));
const firstPageIds = task.catalog.items.map((row) => row.id);
taskTable.searchInput.focus();
const pagingObserver = taskTable.pageObserver, sentinel = pagingObserver.targets[0];
assert.equal(pagingObserver.options.rootMargin, '400px');
assert.equal(pagingObserver.options.root, undefined);
const beforePaging = requests.filter(({ path }) => path.startsWith('/api/v1/media/search')).length;
pagingObserver.callback([{ target: sentinel, isIntersecting: true }]);
assert.ok(taskTable.textContent.includes(search.SEARCH_T.loadingMore));
pagingObserver.callback([{ target: sentinel, isIntersecting: true }]);
await settle();
assert.equal(requests.filter(({ path }) => path.startsWith('/api/v1/media/search')).length, beforePaging + 1);
assert.equal(task.catalog.items.length, 100);
assert.deepEqual(task.catalog.items.slice(0, 50).map((row) => row.id), firstPageIds);
assert.equal(document.activeElement, taskTable.searchInput);
assert.equal(find(task, (node) => node.localName === 'cab-search-table')[0], taskTable);
assert.ok(taskTable.textContent.includes(search.SEARCH_T.loadedMore(100)));
while (task.catalog.next_cursor) { taskTable.pageObserver.trigger(); await settle(); }
assert.equal(task.catalog.items.length, fixtureRows.length);
assert.equal(task.catalog.next_cursor, null);
assert.ok(taskTable.textContent.includes(search.SEARCH_T.loadedEnd(fixtureRows.length)));
const afterPaging = requests.length;
await task.catalogNextPage();
assert.equal(requests.length, afterPaging);
assert.equal(document.activeElement, taskTable.searchInput);
const fitRow = task.catalog.items[0], unsizedRow = task.catalog.items[30];
fitRow.size = { bytes: 120000000000, fit: 'no', build: 'fp32', builds: 1 };
unsizedRow.size = null;
task.drawTask();
assert.ok(!taskTable.rowElements.some((row) => row.getAttribute('data-row-id') === fitRow.id));
assert.ok(taskTable.rowElements.some((row) => row.getAttribute('data-row-id') === unsizedRow.id));
assert.ok(taskTable.textContent.includes(search.SEARCH_T.loadedMatchEnd(fixtureRows.length - 1, fixtureRows.length)));
buttons(taskTable, search.SEARCH_T.wontFit(1))[0].click();
assert.ok(taskTable.rowElements.some((row) => row.getAttribute('data-row-id') === fitRow.id));
buttons(taskTable, search.SEARCH_T.wontFit(1))[0].click();
assert.ok(!taskTable.rowElements.some((row) => row.getAttribute('data-row-id') === fitRow.id));
taskTable.sortColumn('downloads');
const catalogOrder = taskTable.querySelector('select');
catalogOrder.value = 'likes'; catalogOrder.onchange();
assert.equal(task.catalog.items.length, 0);
assert.equal(task.catalog.next_cursor, null);
await settle();
assert.equal(taskTable.sort.key, 'server_order');
assert.equal(taskTable.headerCycle, null);
assert.equal(task.catalog.items.length, 50);
assert.ok(requests.filter(({ path }) => path.startsWith('/api/v1/media/search')).at(-1).path.includes('sort=likes'));
assert.ok(task.sizeCache.size >= 24);
assert.ok(task.catalog.items.some((row) => task.sizeCache.has(row.id)));
assert.ok(task.catalog.items.filter((row) => task.sizeCache.has(row.id)).every((row) => row.size));
const hidden = task.catalog.hidden.floors;
buttons(taskTable, search.SEARCH_T.hiddenFloors(hidden))[0].click(); await settle();
assert.equal(task.catalogOptions.floors, false);
assert.equal(task.catalog.hidden.floors, 0);
assert.ok(requests.filter(({ path }) => path.startsWith('/api/v1/media/search')).at(-1).path.includes('floors=0'));
buttons(taskTable, search.SEARCH_T.hiddenFloors(0))[0].click(); await settle();
assert.equal(task.catalogOptions.floors, true);
buttons(taskTable, search.SEARCH_T.separateQuants)[0].click(); await settle();
assert.equal(task.catalogOptions.fold, false);
assert.ok(task.catalog.items.every((row) => !row.folded.length));
assert.ok(requests.filter(({ path }) => path.startsWith('/api/v1/media/search')).at(-1).path.includes('fold=0'));
buttons(taskTable, search.SEARCH_T.separateQuants)[0].click(); await settle();
const bestOrder = taskTable.querySelector('select'); bestOrder.value = 'best'; bestOrder.onchange(); await settle();
const foldedParent = task.catalog.items.find((row) => row.folded.length === 3);
assert.ok(foldedParent);
assert.ok(taskTable.textContent.includes(search.SEARCH_T.quants(3)));
const quantDetail = taskTable.detail(foldedParent);
assert.ok(quantDetail.textContent.includes(search.SEARCH_T.quantizedCopies));
for (const quant of foldedParent.folded) assert.ok(links(quantDetail).some((link) => link.getAttribute('href') === 'https://huggingface.co/' + quant.id.replace(/^hf:/, '')));
const pendingSearches = new Map();
respond = (path) => {
  if (path.startsWith('/api/v1/media/search')) {
    const query = new URL('http://local' + path).searchParams.get('q');
    return new Promise((resolve) => pendingSearches.set(query, () => resolve(json(fixtures.FIXTURE_SEARCH['make-picture'](query)))));
  }
  return new Response('{}', { status: 503 });
};
const staleSearch = task.catalogQuery('fixture-maker-69');
await settle();
const latestSearch = task.catalogQuery('fixture-maker-70');
await settle();
pendingSearches.get('fixture-maker-70')();
await latestSearch;
assert.equal(task.catalog.items[0].maker, 'fixture-maker-70');
pendingSearches.get('fixture-maker-69')();
await staleSearch;
assert.equal(task.catalog.items[0].maker, 'fixture-maker-70');

const pendingPages = [];
respond = (path) => {
  if (!path.startsWith('/api/v1/media/search')) return new Response('{}', { status: 503 });
  const params = new URL('http://local' + path).searchParams;
  return new Promise((resolve) => pendingPages.push(() => resolve(json(fixtures.FIXTURE_SEARCH['make-picture'](params.get('q') || '', { cursor: params.get('cursor'), sort: params.get('sort'), floors: params.get('floors') !== '0', fold: params.get('fold') !== '0' })))));
};
const initialPages = task.catalogQuery(''); await settle(); pendingPages.shift()(); await initialPages;
const stalePage = task.catalogNextPage(); await settle();
const staleSignal = requests.filter(({ path }) => path.startsWith('/api/v1/media/search')).at(-1).opts.signal;
task.catalogOptions.sort = 'new';
const resetPages = task.catalogQuery(''); await settle();
assert.equal(staleSignal.aborted, true);
assert.equal(pendingPages.length, 2);
pendingPages.pop()(); await resetPages;
const newestIds = task.catalog.items.map((row) => row.id);
pendingPages.shift()(); await stalePage;
assert.deepEqual(task.catalog.items.map((row) => row.id), newestIds);
const staleFloors = task.catalogNextPage(); await settle();
task.catalogOptions.floors = false;
const resetFloors = task.catalogQuery(''); await settle();
pendingPages.pop()(); await resetFloors;
const unfilteredIds = task.catalog.items.map((row) => row.id);
pendingPages.shift()(); await staleFloors;
assert.deepEqual(task.catalog.items.map((row) => row.id), unfilteredIds);
assert.equal(task.catalog.hidden.floors, 0);

const sampleRows = [
  { id: 'first', name: 'Café art model', maker: 'Ada', tags: ['line art'], description: 'portrait study', kind: 'lora', source: 'hf', downloads: 20, windows: ['now'] },
  { id: 'second', name: 'Other model', maker: 'Béa', tags: ['anime'], description: '', kind: 'base', source: 'civitai', downloads: 5, windows: ['new'] },
];
assert.equal(search.parseQuery('"line art" -anime kind:lora age:<30').chips.length, 4);
assert.ok(search.matchRow(sampleRows[0], 'cafe kind:lora'));
assert.ok(!search.matchRow(sampleRows[0], 'cafe -line'));
assert.equal(search.whyMatched(sampleRows[0], 'portrait').join(' '), 'Matched description: portrait.');
assert.equal(search.facetCounts(sampleRows, [], {}, { source: ['hf', 'civitai'] }).source.hf, 1);
const presetDoc = search.exportPresets([{ id: 'mine', label: 'Mine', query: [], filters: {}, sort: null, columns: [], builtin: false }]);
assert.equal(search.importPresets(presetDoc)[0].label, 'Mine');
assert.throws(() => search.importPresets('{"version":2,"presets":[]}'));
assert.equal(JSON.stringify(search.decodeUrlState(search.encodeUrlState({ query: [], filters: {}, sort: null, preset: 'now', hiddenColumns: ['likes'] }))), JSON.stringify({ query: [], filters: {}, sort: null, preset: 'now', hiddenColumns: ['likes'] }));
const SearchTable = definitions.get('cab-search-table');
const approximateTable = new SearchTable();
Object.assign(approximateTable, { rows: sampleRows, columns: [{ key: 'name', label: 'Model' }], presets: [{ id: 'all', label: 'All', window: 'all', sort: { key: 'downloads', dir: 'desc' } }], activePreset: 'all', query: search.parseQuery('unseen').chips, semanticHook: async () => ({ available: true, scores: { first: 0.44 } }) });
approximateTable.render();
await settle();
assert.ok(approximateTable.textContent.includes(search.SEARCH_T.approximate));
const unavailableTable = new SearchTable();
Object.assign(unavailableTable, { rows: sampleRows, columns: [{ key: 'name', label: 'Model' }], presets: [{ id: 'all', label: 'All', window: 'all', sort: { key: 'downloads', dir: 'desc' } }], activePreset: 'all', query: search.parseQuery('unseen').chips, semanticHook: async () => ({ available: false, scores: {} }) });
unavailableTable.render();
await settle();
assert.ok(unavailableTable.textContent.includes(search.SEARCH_T.empty));

respond = (path) => {
  if (path.startsWith('/api/v1/media/tasks')) return json(fixtures.FIXTURE_TASKS);
  if (path.startsWith('/api/v1/media/picks')) return json(fixtures.FIXTURE_PICKS);
  if (path.startsWith('/api/v1/media/model-card')) return json({ variant: { name: 'Card title' } });
  return new Response('{}', { status: 503 });
};
home = await render('cab-media', '#/media');
assert.ok(home.textContent.includes('Card title'));
await cabinet.namespace.mediaTrending('edit picture', 'new', 100);
assert.ok(requests.at(-1).path.includes('task=edit+picture&window=new&limit=50'));
const beforeFixture = requests.length;
location.search = '?fixture=1';
assert.equal((await cabinet.namespace.mediaTasks()).fixture, true);
assert.equal(requests.length, beforeFixture);
location.search = '';

respond = () => new Response('{}', { status: 503 });
const remote = await render('cab-model', '#/media/model/owner%2Fmodel');
assert.ok(remote.textContent.includes(T.taskNotInstalled));
assert.ok(links(remote).some((node) => node.getAttribute('href') === 'https://huggingface.co/owner/model'));
assert.equal(buttons(remote, T.useTaskModel).length, 0);
const civitaiRemote = await render('cab-model', '#/media/model/civitai%3A1234');
assert.ok(links(civitaiRemote).some((node) => node.getAttribute('href') === 'https://civitai.com/models/1234'));

console.log('Media fixture render checks passed: tasks, picks, ranks, merged figures, tabs, choices, source states, route fallbacks, and remote models.');

const views = await load('ui/views.js');
await views.evaluate();
location.hash = '#/host/fixture-node?fixture=1';
const beforePressureFixture = requests.length;
await cabinet.namespace.refresh();
assert.equal(requests.length, beforePressureFixture);
assert.equal(cabinet.namespace.store.gate, fixtures.FIXTURE_GATE);
const machine = document.createElement('cab-host');
machine.setAttribute('name', 'fixture-node');
machine.connectedCallback();
const pressure = () => machine.querySelectorAll('section').find((section) => section.querySelector('h2')?.textContent === 'Pressure');
assert.ok(machine.textContent.includes('Memory ledger'));
assert.ok(machine.textContent.includes('Engines'));
assert.ok(pressure().textContent.includes('Cogitator is shedding for 42s.'));
assert.ok(pressure().textContent.includes('Fixture data.'));
assert.ok(pressure().textContent.includes('Cogitator may use4.0 GB'));
assert.ok(pressure().textContent.includes('Cogitator4.0 GB'));
assert.ok(pressure().textContent.includes('Loaded engine estimate6.0 GB'));
assert.ok(pressure().textContent.includes('fixture-chatloadedsheddingdraining'));
assert.ok(pressure().textContent.indexOf('Game.exe') < pressure().textContent.indexOf('Browser.exe'));
assert.equal(pressure().querySelectorAll('i').length, 3);
const gateFixture = structuredClone(fixtures.FIXTURE_GATE);
const setGate = (value) => { cabinet.namespace.store.gate = value; machine.tick(); };
setGate({ ...gateFixture, pressure: { ...gateFixture.pressure, active: false, over_budget: false, loaded_mb: 4000, shedding: [], draining: [] } });
assert.ok(pressure().textContent.includes('No pressure'));
assert.ok(!pressure().textContent.includes('Cogitator is shedding'));
setGate({ ...gateFixture, pressure: { ...gateFixture.pressure, active: false, shedding_enabled: false, shedding: [], draining: [] } });
assert.ok(pressure().textContent.includes('Over budget, shedding off'));
assert.ok(!pressure().textContent.includes('No pressure'));
assert.ok(pressure().querySelector('.chip').className.includes('warn'));
setGate({ ...gateFixture, pressure: { ...gateFixture.pressure, active: false, shedding: [], draining: [] } });
assert.equal(pressure().querySelector('.chip').textContent, 'Over budget');
assert.ok(pressure().querySelector('.chip').className.includes('warn'));
setGate({ ...gateFixture, sample: { ...gateFixture.sample, vram_cogitator_mb: undefined } });
assert.ok(pressure().textContent.includes('Cogitator (estimated)6.0 GB'));
setGate({ ...gateFixture, sample: { vram_total_mb: null, vram_free_mb: null }, pressure: { active: false, loaded_mb: 6000, shedding: [], draining: [] } });
assert.ok(pressure().textContent.includes('cannot read video memory'));
assert.equal(pressure().querySelectorAll('i').length, 0);
assert.ok(!pressure().textContent.includes('GB'));
setGate({ enabled: false });
assert.ok(pressure().textContent.includes('load gate is disabled'));
setGate({ ...gateFixture, pressure: undefined });
assert.ok(pressure().textContent.includes('does not report pressure'));
const unsafe = '<img src=x onerror=alert(1)>';
setGate({ ...gateFixture, vram_holders: [{ name: unsafe, mb: 100 }], loaded: [{ id: unsafe }], pressure: { ...gateFixture.pressure, shedding: [unsafe], draining: [unsafe] } });
assert.ok(pressure().textContent.includes(unsafe));
assert.equal(pressure().querySelectorAll('img').length, 0);
setGate({ ...gateFixture, sample: { ...gateFixture.sample, vram_cogitator_mb: 20000 }, pressure: { ...gateFixture.pressure, external_mb: 20000 } });
const widths = pressure().querySelectorAll('i').map((node) => Number(node.getAttribute('style').match(/width:([\d.]+)%/)[1]));
assert.ok(widths.every((width) => width >= 0 && width <= 100));
assert.ok(widths.reduce((total, width) => total + width, 0) <= 100);
cabinet.namespace.store.offline = true;
setGate(gateFixture);
assert.ok(pressure().textContent.includes('Offline, last known pressure'));
cabinet.namespace.store.offline = false;
location.hash = '#/host/fixture-node';
respond = (path) => {
  if (path === '/api/v1/hosts') return json(fixtures.FIXTURE_PRESSURE_HOSTS);
  if (path === '/api/v1/gate') return new Response(JSON.stringify(gateFixture), { headers: { 'x-cogitator-offline': '1' } });
  return json({});
};
await cabinet.namespace.refresh();
assert.ok(requests.some((request) => request.path === '/api/v1/gate'));
assert.ok(pressure().textContent.includes('Offline, last known pressure'));
assert.ok(!pressure().textContent.includes('Fixture data.'));
respond = (path) => path === '/api/v1/gate' ? new Response('{}', { status: 503 }) : json(path === '/api/v1/hosts' ? fixtures.FIXTURE_PRESSURE_HOSTS : {});
await cabinet.namespace.refresh();
assert.equal(cabinet.namespace.store.failing, false);
assert.equal(cabinet.namespace.store.gate, null);
assert.ok(pressure().textContent.includes('gateway is not answering the pressure request'));
respond = (path) => json(path === '/api/v1/gate' ? gateFixture : path === '/api/v1/hosts' ? fixtures.FIXTURE_PRESSURE_HOSTS : {});
await cabinet.namespace.refresh();
assert.equal(cabinet.namespace.store.gateFailing, false);
assert.ok(!pressure().textContent.includes('Offline, last known pressure'));
assert.ok(pressure().textContent.includes('Cogitator is shedding'));
cabinet.namespace.store.hosts.peers = [{ name: 'peer', up: true, ledger: fixtures.FIXTURE_PRESSURE_HOSTS.self.ledger }];
machine.setAttribute('name', 'peer');
machine.tick(true);
assert.equal(pressure(), undefined);
console.log('Pressure fixture render checks passed: memory, states, escaping, offline readings, gate failures, and recovery.');
