// Media: task picks and recency lists, installed models, family bundles, and the model browser.
// Everything is built with h(), so nothing from a model's own metadata is parsed as HTML.

import { h, api, apiBlob, bytes, toast, mediaTasks, mediaTrending, mediaSearch, mediaPicks, mediaSizes, mediaSimilar, mediaFixture } from '/ui/cabinet.js';
import { SEARCH_T, markedText } from '/ui/search-table.js';
import { MEDIA_T } from '/ui/fixtures.js';

const EXTERNAL = { target: '_blank', rel: 'noopener noreferrer' };

// All sentences the page shows live here, so they can be edited in one place.
const T = {
  ...MEDIA_T,
  title: 'Media models',
  lead: 'The image, video, and voice models installed on this machine.',
  unavailable: 'This machine does not run image, video, or voice generation, so there are no media models to show.',
  failed: 'Could not load the model list:',
  loading: 'Loading models...',
  search: 'Search by name, base model, file, or trigger word',
  searchLabel: 'Search installed models',
  allKinds: 'All',
  baseLabel: 'Base model',
  anyBase: 'Any base model',
  sortLabel: 'Sort',
  sorts: { name: 'Name', size: 'Largest', new: 'Newest' },
  mature: 'Show mature previews',
  count: (n, total) => (n === total ? `${total} ${total === 1 ? 'model' : 'models'}` : `${n} of ${total} models`),
  total: (b) => `${b} on disk`,
  empty: 'No models match.',
  emptyHint: 'Clear the search or change the filters.',
  none: 'No image, video, or voice models are installed yet.',
  noPreview: 'No preview',
  matureChip: 'mature',
  mature_hidden: 'Mature preview hidden',
  triggerHint: 'Trigger words. Click one to copy it.',
  copied: (w) => `Copied "${w}"`,
  copyFailed: 'Could not copy: the browser blocked clipboard access.',
  details: 'Open this model: samples, variants, compare, and LoRAs',
  civitai: 'Model page',
  hash: 'SHA-256',
  hashCopied: 'Copied the hash',
  kindGroupLabel: 'Kind',
  noHash: 'not hashed yet',
  by: (a) => `by ${a}`,
  kinds: {
    checkpoint: 'Checkpoints',
    'diffusion-model': 'Diffusion models',
    lora: 'LoRAs',
    vae: 'VAEs',
    'text-encoder': 'Text encoders',
    controlnet: 'ControlNets',
    upscaler: 'Upscalers',
    adapter: 'Adapters',
    detector: 'Detectors',
    embedding: 'Embeddings',
    audio: 'Audio',
    other: 'Other',
  },
};

const kindName = (k) => T.kinds[k] || k;
const store = { models: null, error: null };
const blobs = new Map();

async function preview(id) {
  if (!blobs.has(id)) blobs.set(id, apiBlob('/api/v1/media/models/preview?id=' + encodeURIComponent(id)).catch(() => null));
  return blobs.get(id);
}

function remember(key, fallback) {
  try { return localStorage.getItem(key) ?? fallback; } catch (e) { return fallback; }
}
function save(key, value) {
  try { localStorage.setItem(key, value); } catch (e) { /* storage blocked: the choice lasts until the page closes */ }
}

async function copy(text, done) {
  try { await navigator.clipboard.writeText(text); toast(done); } catch (e) { toast(T.copyFailed, true); }
}

function card(m, mature) {
  const hide = m.nsfw && !mature;
  const frame = h('div', { class: 'mcard-art' + (hide ? ' hidden-art' : '') });
  if (m.preview && !hide) {
    frame.append(h('span', { class: 'faint' }, '...'));
    frame.dataset.preview = m.id;
  } else {
    frame.append(h('span', { class: 'faint' }, hide ? T.mature_hidden : T.noPreview));
  }
  const words = (m.trained_words || []).slice(0, 12).map((w) => h('button', { type: 'button', class: 'chip quiet word', title: T.triggerHint, onclick: () => copy(w, T.copied(w)) }, w));
  return h('article', { class: 'plate mcard' },
    frame,
    h('div', { class: 'mcard-body stack', style: 'gap:8px' },
      h('div', null, h('a', { href: '#/media/model/' + encodeURIComponent(m.id), title: T.details }, h('b', null, m.name)), m.version ? h('span', { class: 'faint' }, '  ' + m.version) : null),
      h('div', { class: 'row', style: 'gap:6px' },
        h('span', { class: 'chip quiet' }, kindName(m.kind)),
        m.base ? h('span', { class: 'chip ok' }, m.base) : null,
        m.nsfw ? h('span', { class: 'chip warn' }, T.matureChip) : null),
      words.length ? h('div', { class: 'row', style: 'gap:6px' }, words) : null,
      h('div', { class: 'faint mono', style: 'word-break:break-all' }, m.file),
      h('div', { class: 'row', style: 'justify-content:space-between' },
        h('span', { class: 'muted' }, bytes(m.size)),
        m.author ? h('span', { class: 'faint' }, T.by(m.author)) : null),
      h('div', { class: 'row', style: 'justify-content:space-between' },
        m.civitai ? h('a', { href: `https://civitai.com/models/${m.civitai.model_id}?modelVersionId=${m.civitai.version_id}`, ...EXTERNAL }, T.civitai) : (m.repo ? h('a', { href: 'https://huggingface.co/' + m.repo, ...EXTERNAL }, m.repo) : h('span')),
        m.sha256
          ? h('button', { type: 'button', class: 'linkish mono', title: T.hash + ' ' + m.sha256, onclick: () => copy(m.sha256, T.hashCopied) }, m.sha256.slice(0, 10))
          : h('span', { class: 'faint' }, T.noHash))));
}

class CabInstalledMedia extends HTMLElement {
  connectedCallback() {
    this.kind = 'all';
    this.query = '';
    this.base = '';
    this.sort = remember('cab.media.sort', 'name');
    this.mature = remember('cab.media.mature', '0') === '1';
    this.body = h('div');
    this.append(this.body);
    this.body.append(h('div', { class: 'empty' }, T.loading));
    this.load();
  }

  disconnectedCallback() {
    this.watch?.disconnect();
  }

  async load() {
    try {
      store.models = (await api('/api/v1/media/models')).models;
      store.error = null;
    } catch (e) {
      store.models = null;
      store.error = e.code === 'media_unavailable' ? T.unavailable : `${T.failed} ${e.message}`;
    }
    this.draw();
  }

  draw() {
    if (store.error) return this.body.replaceChildren(h('div', { class: 'note' }, store.error));
    const all = store.models;
    if (!all.length) return this.body.replaceChildren(h('div', { class: 'note' }, T.none));
    const kinds = [...new Set(all.map((m) => m.kind))];
    const bases = [...new Set(all.map((m) => m.base).filter(Boolean))].sort();
    this.seg = h('div', { class: 'seg', role: 'group', 'aria-label': T.kindGroupLabel },
      [['all', T.allKinds], ...kinds.map((k) => [k, kindName(k)])].map(([k, name]) => h('button', { type: 'button', class: this.kind === k ? 'on' : '', onclick: () => { this.kind = k; this.refreshList(); this.markSeg(); } }, name)));
    const search = h('input', { type: 'search', placeholder: T.search, 'aria-label': T.searchLabel, value: this.query, oninput: (e) => { this.query = e.target.value; this.refreshList(); } });
    const base = h('select', { 'aria-label': T.baseLabel, onchange: (e) => { this.base = e.target.value; this.refreshList(); } },
      h('option', { value: '' }, T.anyBase), bases.map((b) => h('option', { value: b, selected: b === this.base }, b)));
    const sort = h('select', { 'aria-label': T.sortLabel, onchange: (e) => { this.sort = e.target.value; save('cab.media.sort', this.sort); this.refreshList(); } },
      Object.entries(T.sorts).map(([v, name]) => h('option', { value: v, selected: v === this.sort }, name)));
    const mature = h('input', { type: 'checkbox', id: 'mature', style: 'width:auto;min-height:0', checked: this.mature, onchange: (e) => { this.mature = e.target.checked; save('cab.media.mature', this.mature ? '1' : '0'); this.refreshList(); } });
    this.count = h('span', { class: 'muted' });
    this.list = h('div', { class: 'grid mgrid' });
    this.body.replaceChildren(h('div', { class: 'stack' },
      h('div', { class: 'row grow' }, search, base, sort),
      h('div', { class: 'row', style: 'justify-content:space-between' }, this.seg, h('label', { class: 'row', for: 'mature' }, mature, h('span', { class: 'muted' }, T.mature))),
      this.count, this.list));
    this.refreshList();
  }

  markSeg() {
    [...this.seg.children].forEach((b, i) => b.classList.toggle('on', (i === 0 ? 'all' : [...new Set(store.models.map((m) => m.kind))][i - 1]) === this.kind));
  }

  matches(m) {
    if (this.kind !== 'all' && m.kind !== this.kind) return false;
    if (this.base && m.base !== this.base) return false;
    const q = this.query.trim().toLowerCase();
    if (!q) return true;
    return [m.name, m.version, m.base, m.file, m.author, ...(m.trained_words || [])].some((s) => s && s.toLowerCase().includes(q));
  }

  refreshList() {
    const all = store.models;
    const shown = all.filter((m) => this.matches(m));
    const by = { name: (a, b) => a.name.localeCompare(b.name), size: (a, b) => b.size - a.size, new: (a, b) => b.modified - a.modified }[this.sort];
    shown.sort(by);
    this.count.textContent = T.count(shown.length, all.length) + '  ' + T.total(bytes(shown.reduce((n, m) => n + m.size, 0)));
    if (!shown.length) {
      this.list.replaceChildren(h('div', { class: 'empty' }, T.empty, h('div', { class: 'faint' }, T.emptyHint)));
      return;
    }
    this.list.replaceChildren(...shown.map((m) => card(m, this.mature)));
    this.watch?.disconnect();
    this.watch = new IntersectionObserver((entries) => {
      for (const e of entries) {
        if (!e.isIntersecting) continue;
        this.watch.unobserve(e.target);
        const id = e.target.dataset.preview;
        preview(id).then((url) => {
          if (url && e.target.isConnected) e.target.replaceChildren(h('img', { src: url, alt: '', loading: 'lazy' }));
        });
      }
    }, { rootMargin: '200px' });
    this.list.querySelectorAll('[data-preview]').forEach((el) => this.watch.observe(el));
  }
}
customElements.define('cab-installed-media', CabInstalledMedia);

const plainId = (id) => id.replace(/^hf:/, '');
const fixtureQuery = () => mediaFixture() ? '?fixture=1' : '';
const modelAddress = (id) => '#/media/model/' + encodeURIComponent(plainId(id)) + fixtureQuery();
const mediaAddress = (path = '') => '#/media' + path + fixtureQuery();
const fmtN = (n) => n == null ? T.unknown : n >= 1000 ? (n / 1000).toFixed(1).replace('.0', '') + 'k' : String(n);

function modelSize(size) {
  if (!size) return h('span', { class: 'muted' }, T.sizeUnknown);
  const color = { gpu: 'ok', split: 'warn', cpu: 'quiet', no: 'bad', unknown: 'quiet' }[size.fit] || 'quiet';
  return h('div', { class: 'stack', style: 'gap:4px' },
    h('span', { class: 'mono' }, bytes(size.bytes)),
    h('span', { class: 'muted mp-sub' }, T.buildLine(size.build, size.builds)),
    h('span', { class: 'chip ' + color }, T.fitPhrases[size.fit] || T.fitPhrases.unknown));
}

function mediaTabs(active) {
  return h('nav', { class: 'media-tabs row', 'aria-label': T.tabsLabel },
    [['', T.tasksTab], ['/installed', T.installedTab], ['/families', T.familiesTab], ['/browse', T.browseTab]].map(([path, label]) =>
      h('a', { class: 'btn' + (path === active ? ' primary' : ''), href: mediaAddress(path), 'aria-current': path === active ? 'page' : null }, label)));
}

function retryNote(retry) {
  return h('div', { class: 'note stack' }, h('span', { class: 'muted' }, T.nothingLoaded), h('button', { type: 'button', onclick: retry }, T.retry));
}

function installedModel(models, id) {
  return models.find((m) => m.id === id || (id.startsWith('hf:') && m.repo === plainId(id)) || (id.startsWith('civitai:') && String(m.civitai?.model_id) === id.split(':')[1]));
}

function modelAction(models, id, runnable) {
  const model = installedModel(models, id);
  if (!model || !runnable) return h('a', { class: 'btn', href: modelAddress(id) }, T.getTaskModel);
  return h('button', { type: 'button', class: 'primary', onclick: () => {
    try { localStorage.setItem('cab.media.use', model.id); toast(T.nextJob); } catch (e) { toast(T.choiceFailed, true); }
  } }, T.useTaskModel);
}

class CabMedia extends HTMLElement {
  connectedCallback() {
    const path = location.hash.split('?')[0].replace(/^#\/media/, '');
    this.profiles = new Map();
    this.now = new Map();
    this.body = h('div', { class: 'stack', 'aria-live': 'polite' });
    this.append(h('div', { class: 'stack' },
      path === '/browse' ? null : h('div', null, h('h1', null, T.title), path === '/families' ? null : h('p', { class: 'muted' }, path === '/installed' ? T.lead : T.taskLead)), mediaTabs(path), this.body));
    if (path === '/installed') this.body.append(h('cab-installed-media'));
    else if (path === '/browse') this.body.append(h('cab-discover'));
    else if (path === '/families') this.loadFamilies();
    else this.loadTasks();
  }

  disconnectedCallback() { this.gone = true; }

  async loadTasks() {
    this.body.replaceChildren(h('div', { class: 'empty' }, T.tasksLoading));
    const [tasks, picks] = await Promise.all([mediaTasks(), mediaPicks()]);
    if (this.gone) return;
    this.tasks = tasks;
    this.picks = picks;
    this.now.clear();
    this.drawTasks();
    await Promise.all((tasks?.tasks || []).map(async (task) => {
      const now = await mediaTrending(task.id);
      if (this.gone) return;
      this.now.set(task.id, now);
      this.drawTasks();
    }));
    await this.loadNames(Object.values(picks?.tasks || {}).map((p) => p.pick?.id).filter(Boolean));
    if (!this.gone) this.drawTasks();
  }

  async loadNames(ids) {
    await Promise.all([...new Set(ids)].map(async (id) => {
      if (mediaFixture() || this.picks?.fixture || this.profiles.has(id)) return;
      const [profile, card] = await Promise.all([
        api('/api/v1/media/profile?id=' + encodeURIComponent(plainId(id))).catch(() => null),
        api('/api/v1/media/model-card?id=' + encodeURIComponent(id)).catch(() => null),
      ]);
      const name = profile?.identity?.name?.value || card?.variant?.name;
      this.profiles.set(id, typeof name === 'string' ? name : null);
    }));
  }

  name(id) {
    const item = [...this.now.values()].flatMap((r) => r.items || []).find((i) => i.id === id);
    return this.profiles.get(id) || item?.name || id;
  }

  fixtureNote() {
    return this.sizes?.fixture || this.tasks?.fixture || this.picks?.fixture || [...this.now.values()].some((r) => r.fixture)
      ? h('div', { class: 'note warn' }, T.fixtureNote) : null;
  }

  drawTasks() {
    const tasks = this.tasks?.tasks || [];
    if (!tasks.length) return this.body.replaceChildren(retryNote(() => this.loadTasks()));
    const plates = tasks.map((task) => {
      const pick = this.picks?.tasks?.[task.id]?.pick;
      const top = this.now.get(task.id)?.items?.[0];
      const headline = pick ? this.name(pick.id) : top?.name || top?.id;
      return h('article', { class: 'media-task' },
        h('a', { class: 'plate link stack media-task-link', href: mediaAddress('/task/' + encodeURIComponent(task.id)) },
          h('div', { class: 'plate-head' }, h('h2', null, task.label), !task.runnable ? h('span', { class: 'chip quiet' }, T.browseOnly) : null),
          h('p', { class: 'muted' }, task.blurb),
          headline ? h('div', { class: 'stack media-headline' }, h('span', { class: 'label' }, pick ? T.curated : T.trendingHeadline), h('strong', null, headline)) : h('span', { class: 'faint' }, T.nothingLoaded)),
        !headline ? h('button', { class: 'media-task-retry', type: 'button', 'aria-label': T.retry + ': ' + task.label, onclick: () => this.loadTasks() }, T.retry) : null);
    });
    this.body.replaceChildren(...[this.fixtureNote(), this.picks == null || this.picks.error ? h('div', { class: 'note' }, T.picksUnavailable) : null, h('div', { class: 'grid media-tasks' }, plates)].filter(Boolean));
  }

  async loadFamilies() {
    this.body.replaceChildren(h('div', { class: 'empty' }, T.loading));
    const bundles = await api('/api/v1/media/bundles').then((r) => r.bundles).catch(() => null);
    if (this.gone) return;
    if (!bundles) return this.body.replaceChildren(retryNote(() => this.loadFamilies()));
    if (!bundles.length) return this.body.replaceChildren(h('div', { class: 'note' }, T.familiesEmpty));
    this.body.replaceChildren(h('div', { class: 'plate mp-scroll', tabindex: '0', role: 'region', 'aria-label': T.familiesTab },
      h('table', null, h('thead', null, h('tr', null, Object.values(T.familyCols).map((label) => h('th', { scope: 'col' }, label)))),
        h('tbody', null, bundles.map((b) => h('tr', null,
          h('td', null, b.family?.name || T.familyUnknown), h('td', null, h('a', { href: modelAddress(b.model_id) }, b.name)),
          h('td', null, b.complete == null ? T.partsUnknown : b.complete ? T.partsReady : T.partsMissing)))))));
  }
}
customElements.define('cab-media', CabMedia);

class CabMediaTask extends CabMedia {
  disconnectedCallback() { super.disconnectedCallback(); this.catalogRequest?.abort(); this.sizeObserver?.disconnect(); }

  connectedCallback() {
    this.taskId = decodeURIComponent(location.hash.split('?')[0].replace(/^#\/media\/task\//, ''));
    this.profiles = new Map();
    this.now = new Map();
    this.models = [];
    this.sizes = null;
    this.catalog = null;
    this.catalogSeq = 0;
    this.catalogOptions = { sort: 'best', floors: true, fold: true };
    this.pickCollapsed = false;
    this.pickExpanded = false;
    this.body = h('div', { class: 'stack', 'aria-live': 'polite' });
    this.append(h('div', { class: 'stack' }, mediaTabs(''), h('a', { href: mediaAddress() }, T.backTasks), this.body));
    this.loadTask();
  }

  async loadTask() {
    this.body.replaceChildren(h('div', { class: 'empty' }, T.tasksLoading));
    const [tasks, picks, models, ...lists] = await Promise.all([
      mediaTasks(), mediaPicks(), api('/api/v1/media/models').then((r) => r.models).catch(() => []),
      ...Object.keys(T.windows).map((window) => mediaTrending(this.taskId, window)),
    ]);
    if (this.gone) return;
    this.tasks = tasks;
    this.picks = picks;
    this.models = models;
    this.task = tasks?.tasks?.find((t) => t.id === this.taskId);
    this.now = new Map(Object.keys(T.windows).map((w, i) => [w, lists[i]]));
    this.drawTask();
    const selection = picks?.tasks?.[this.taskId];
    const ids = [...new Set([selection?.pick, ...(selection?.alternatives || []), ...(selection?.newest || [])].filter(Boolean).map((p) => p.id))];
    const chunks = Array.from({ length: Math.ceil(ids.length / 20) }, (_, i) => ids.slice(i * 20, i * 20 + 20));
    const [responses] = await Promise.all([Promise.all(chunks.map((batch) => mediaSizes(batch))), this.loadNames(ids)]);
    if (this.gone) return;
    const sized = responses.filter(Boolean);
    this.sizes = sized.length ? { fixture: sized.some((r) => r.fixture), host: sized[0].host, sizes: Object.assign({}, ...sized.map((r) => r.sizes)) } : null;
    if (!this.gone) this.drawTask();
  }

  drawTask() {
    if (!this.task) return this.body.replaceChildren(h('div', { class: 'note' }, T.taskMissing), retryNote(() => this.loadTask()));
    const host = [...this.now.values()].find((list) => list?.host)?.host || this.sizes?.host;
    const field = this.searchTable?.searchInput, typing = field && document.activeElement === field, caret = typing ? [field.selectionStart, field.selectionEnd] : null;
    this.body.replaceChildren(...[
      h('div', null, h('h1', null, this.task.label), h('p', { class: 'muted' }, this.task.blurb), !this.task.runnable ? h('span', { class: 'chip quiet' }, T.browseOnly) : null),
      this.fixtureNote(), this.pickSection(), host ? h('p', { class: 'muted' }, T.sizedFor(host.name)) : null, this.searchSection(),
      this.sourcesNote()].filter(Boolean));
    const next = this.searchTable?.searchInput;
    if (typing && next) { next.focus({ preventScroll: true }); next.setSelectionRange?.(...caret); }
  }

  searchSection() {
    const host = [...this.now.values()].find((list) => list?.host)?.host || this.sizes?.host;
    const merged = new Map();
    for (const window of Object.keys(T.windows)) for (const [index, item] of (this.now.get(window)?.items || []).entries()) {
      const row = merged.get(item.id) || { ...item, windows: [], window_order: {} };
      row.windows.push(window);
      row.window_order[window] = index + 1;
      if (item.week_rank != null) row.week_rank = item.week_rank;
      if (item.month_rank != null) row.month_rank = item.month_rank;
      merged.set(item.id, row);
    }
    const allMode = this.searchTable?.activePreset === 'all';
    const rows = allMode && this.catalog ? this.catalog.items : [...merged.values()];
    if (!rows.length && !(allMode && (this.catalog || this.catalogLoading))) return h('div', { class: 'note' }, T.windowUnavailable, ' ', h('button', { type: 'button', onclick: () => this.loadTask() }, T.retry));
    const columns = [
      { key: 'name', label: SEARCH_T.model, render: (row, context) => h('div', null,
        h('a', { class: 'mp-name', href: modelAddress(row.id) }, markedText(row.name || row.id, context.query, 'name')),
        row.folded?.length ? h('span', { class: 'chip quiet' }, SEARCH_T.quants(row.folded.length)) : null,
        h('div', { class: 'muted mono mp-sub' }, markedText(row.maker || T.unknown, context.query, 'maker')),
        context.why.length ? h('div', { class: 'muted mp-sub st-why' }, context.why.join(' ')) : null,
        (row.also || []).map((item) => h('div', { class: 'muted mp-sub' }, h('a', { href: item.url, ...EXTERNAL }, T.alsoOn(SEARCH_T.sourceNames[item.source] || T.unknown)), item.size_bytes != null ? ' ' + bytes(item.size_bytes) : null))) },
      { key: 'source_label', label: SEARCH_T.source },
      { key: 'kind', label: SEARCH_T.kind, render: (row) => h('span', { class: 'chip quiet' }, SEARCH_T.kindNames[row.kind] || row.kind) },
      { key: 'downloads', label: SEARCH_T.downloads, render: (row) => h('div', null, h('span', { class: 'mono' }, fmtN(row.downloads)), row.week_rank != null ? h('div', { class: 'muted mp-sub' }, T.weekRank(row.week_rank)) : null, row.month_rank != null ? h('div', { class: 'muted mp-sub' }, T.monthRank(row.month_rank)) : null, (row.also || []).map((item) => h('div', { class: 'muted mp-sub' }, T.alsoOn(SEARCH_T.sourceNames[item.source] || T.unknown), ': ', fmtN(item.downloads), item.week_rank != null ? h('div', null, T.weekRank(item.week_rank)) : null, item.month_rank != null ? h('div', null, T.monthRank(item.month_rank)) : null))) },
      { key: 'size_bytes', label: SEARCH_T.size, render: (row) => modelSize(row.size) },
      { key: 'likes', label: SEARCH_T.likes, render: (row) => h('div', null, h('span', { class: 'mono' }, fmtN(row.likes)), (row.also || []).map((item) => h('div', { class: 'muted mp-sub' }, T.alsoOn(SEARCH_T.sourceNames[item.source] || T.unknown), ': ', fmtN(item.likes)))) },
      { key: 'age_days', label: SEARCH_T.age, render: (row) => row.age_days == null ? T.unknown : T.ageDays(row.age_days) },
      { key: 'action', label: SEARCH_T.action, render: (row) => modelAction(this.models, row.id, this.task.runnable) },
    ];
    const presets = Object.keys(T.windows).map((window) => ({ id: window, label: { now: SEARCH_T.trending, rising: SEARCH_T.rising, new: SEARCH_T.newReleases }[window], window, sort: { key: 'window_order', dir: 'asc' } }));
    presets.push({ id: 'all', label: SEARCH_T.all, window: 'all', sort: { key: 'server_order', dir: 'asc' }, filters: { fit: ['gpu', 'split', 'cpu', 'unknown'] } });
    const table = this.searchTable || (this.searchTable = h('cab-search-table'));
    table.columns = columns;
    table.rows = rows.map((row) => ({ ...row, size_bytes: row.size?.bytes, source_label: SEARCH_T.sourceNames[row.source] || row.source }));
    table.facets = [
      { key: 'source', label: SEARCH_T.facetSource, values: [...new Set(rows.map((row) => row.source))].map((value) => ({ value, key: 'source', label: SEARCH_T.sourceNames[value] || value })) },
      { key: 'kind', label: SEARCH_T.facetKind, values: [...new Set(rows.map((row) => row.kind))].map((value) => ({ value, key: 'kind', label: SEARCH_T.kindNames[value] || value })) },
      { key: 'fit', label: SEARCH_T.facetFit, values: ['gpu', 'split', 'cpu', 'no', 'unknown'].map((value) => ({ value, key: 'fit', label: SEARCH_T.fitNames[value] })) },
      { key: 'age_days', label: SEARCH_T.facetAge, values: [{ id: 'under', key: 'age_days', exact: false, label: SEARCH_T.ageUnder30, max: 30 }, { id: 'middle', key: 'age_days', exact: false, label: SEARCH_T.age30to90, min: 30, max: 91 }, { id: 'over', key: 'age_days', exact: false, label: SEARCH_T.ageOver90, min: 91 }] },
    ];
    table.presets = presets;
    table.catalogLoading = this.catalogLoading;
    table.catalogUnavailable = this.catalogUnavailable;
    table.catalogMoreLoading = this.catalogMoreLoading;
    table.nextCursor = this.catalog?.next_cursor;
    table.catalogHidden = this.catalog?.hidden?.floors || 0;
    table.catalogSort = this.catalogOptions.sort;
    table.catalogFloors = this.catalogOptions.floors;
    table.catalogFold = this.catalogOptions.fold;
    table.oncatalogoptions = (options) => { Object.assign(this.catalogOptions, options); this.catalogQuery(this.catalogText || ''); };
    table.onloadmore = () => this.catalogNextPage();
    table.onquerychange = (query, searching) => this.catalogQuery(query, searching);
    table.onsearchactivity = (active) => this.searchActivity(active);
    table.semanticHook = (query, candidates) => mediaSimilar(query.slice(0, 200), candidates.map((row) => ({ id: row.id, text: Array.from([row.name, row.maker, ...(row.tags || []), row.base_model, row.description].filter(Boolean).join(' ')).slice(0, 800).join('') })));
    table.detail = (row) => h('section', { class: 'st-detail stack' },
      h('h2', null, row.name), h('p', { class: 'muted' }, [row.maker, SEARCH_T.sourceNames[row.source], SEARCH_T.kindNames[row.kind] || row.kind, row.age_days == null ? T.unknown : T.ageDays(row.age_days), SEARCH_T.likes + ': ' + fmtN(row.likes), SEARCH_T.downloads + ': ' + fmtN(row.downloads), row.window_order?.[table.window] == null ? null : SEARCH_T.rank(row.window_order[table.window])].filter(Boolean).join(', ')),
      row.thumbnail ? h('img', { src: row.thumbnail, alt: '', loading: 'lazy' }) : null,
      h('div', null, h('h3', null, SEARCH_T.why), table.why(row).map((reason) => h('p', null, reason))),
      h('div', null, h('h3', null, SEARCH_T.buildsFit(host?.name || T.unknown)), row.size ? h('table', { class: 'st-builds' }, h('thead', null, h('tr', null, [SEARCH_T.build, SEARCH_T.size, SEARCH_T.fit].map((label) => h('th', { scope: 'col' }, label)))), h('tbody', null, h('tr', null, h('td', null, row.size.build), h('td', null, bytes(row.size.bytes)), h('td', null, SEARCH_T.fitNames[row.size.fit] || SEARCH_T.fitNames.unknown)))) : h('p', null, T.sizeUnknown), h('small', null, SEARCH_T.estimate)),
      row.tags?.length ? h('p', null, h('strong', null, SEARCH_T.tags + ': '), row.tags.join(', ')) : null,
      row.license ? h('p', null, h('strong', null, SEARCH_T.license + ': '), row.license) : null,
      row.base_model ? h('p', null, h('strong', null, SEARCH_T.baseModel + ': '), row.base_model) : null,
      row.description ? h('p', null, h('strong', null, SEARCH_T.description + ': '), row.description) : null,
      row.folded?.length ? h('div', null, h('h3', null, SEARCH_T.quantizedCopies), h('ul', null, row.folded.map((item) => h('li', null,
        h('a', { href: 'https://huggingface.co/' + plainId(item.id), ...EXTERNAL }, item.name),
        h('span', null, ' ', SEARCH_T.downloads, ': ', fmtN(item.downloads), ', ', SEARCH_T.likes, ': ', fmtN(item.likes), ', ', SEARCH_T.size, ': ', item.size ? bytes(item.size.bytes) : T.sizeUnknown))))) : null,
      h('div', { class: 'row' }, modelAction(this.models, row.id, this.task.runnable), h('a', { class: 'btn', href: row.url, ...EXTERNAL }, SEARCH_T.sourcePage)));
    const tableScroll = table.querySelector('.st-table-scroll')?.scrollTop || 0;
    table.render();
    const scrollNode = table.querySelector('.st-table-scroll'); if (scrollNode) scrollNode.scrollTop = tableScroll;
    this.observeCatalogSizes(table, rows);
    return table;
  }

  async catalogQuery(query) {
    const seq = ++this.catalogSeq;
    this.catalogRequest?.abort();
    this.catalogMoreLoading = false;
    if (query == null) { this.catalogLoading = false; if (this.searchTable) this.searchTable.catalogLoading = false; return; }
    this.catalogText = query;
    this.catalog = { items: [], next_cursor: null, hidden: { floors: 0 } };
    this.catalogLoading = true;
    this.drawTask();
    await new Promise((resolve) => setTimeout(resolve, 300));
    if (seq !== this.catalogSeq) return;
    this.catalogRequest = new AbortController();
    const result = await mediaSearch(this.taskId, query, { ...this.catalogOptions, signal: this.catalogRequest.signal });
    if (seq !== this.catalogSeq || this.gone) return;
    this.catalogLoading = false;
    this.catalogUnavailable = !result || Object.values(result.sources || {}).every((status) => status === 'error' || status === 'off');
    this.catalog = result || { items: [], next_cursor: null, hidden: { floors: 0 } };
    this.mergeCatalogSizes();
    this.drawTask();
    this.loadCatalogSizes(this.catalog.items.slice(0, 24));
  }

  async catalogNextPage() {
    if (this.catalogLoading || this.catalogMoreLoading || !this.catalog?.next_cursor || this.searchTable?.activePreset !== 'all') return;
    const seq = this.catalogSeq, cursor = this.catalog.next_cursor;
    this.catalogMoreLoading = true;
    this.drawTask();
    this.catalogRequest = new AbortController();
    const result = await mediaSearch(this.taskId, this.catalogText || '', { ...this.catalogOptions, cursor, signal: this.catalogRequest.signal });
    if (seq !== this.catalogSeq || this.gone) return;
    this.catalogMoreLoading = false;
    if (result) {
      const known = new Set(this.catalog.items.map((row) => row.id));
      this.catalog.items.push(...result.items.filter((row) => !known.has(row.id)));
      Object.assign(this.catalog, { next_cursor: result.next_cursor, hidden: result.hidden, sources: result.sources });
      this.mergeCatalogSizes();
    }
    this.drawTask();
  }

  searchActivity(active) {
    if (this.searchActive == null && !active) { this.searchActive = false; return; }
    if (active === this.searchActive) return;
    this.searchActive = active;
    if (active) {
      this.pickCollapsed = true;
      this.pickExpanded = false;
      requestAnimationFrame(() => { this.searchTable?.searchInput?.scrollIntoView({ behavior: matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth', block: 'start' }); });
    } else {
      this.pickCollapsed = false;
      this.pickExpanded = false;
    }
    this.drawTask();
  }

  async loadCatalogSizes(rows) {
    this.sizeAttempts ||= new Set();
    const ids = rows.filter((row) => !row.size && !this.sizeAttempts.has(row.id)).map((row) => row.id);
    for (const id of ids) this.sizeAttempts.add(id);
    for (let i = 0; i < ids.length; i += 20) {
      const response = await mediaSizes(ids.slice(i, i + 20));
      if (!response || this.gone) continue;
      this.mergeCatalogSizes(response.sizes);
      this.sizes = { ...(this.sizes || {}), host: response.host || this.sizes?.host };
    }
    if (!this.gone) this.drawTask();
  }

  mergeCatalogSizes(sizes) {
    this.sizeCache ||= new Map();
    for (const [id, size] of Object.entries(sizes || {})) if (size) this.sizeCache.set(id, size);
    for (const row of this.catalog?.items || []) if (!row.size && this.sizeCache.has(row.id)) row.size = this.sizeCache.get(row.id);
  }

  observeCatalogSizes(table, rows) {
    if (!this.catalog || !globalThis.IntersectionObserver) return;
    this.sizeObserver?.disconnect();
    const waiting = new Map();
    const runSizeBatch = async () => {
      if (this.sizeBatchRunning || !waiting.size) return;
      const batch = [...waiting.values()].slice(0, 20); for (const row of batch) waiting.delete(row.id);
      this.sizeBatchRunning = true;
      const response = await mediaSizes(batch.map((row) => row.id));
      if (response) this.mergeCatalogSizes(response.sizes);
      this.sizeBatchRunning = false;
      if (!this.gone) this.drawTask();
      if (waiting.size) runSizeBatch();
    };
    this.sizeObserver = new IntersectionObserver((entries) => {
      for (const entry of entries) if (entry.isIntersecting) { const id = entry.target.getAttribute('data-row-id'); const row = rows.find((item) => item.id === id); if (row && !row.size && !this.sizeAttempts?.has(id)) { this.sizeAttempts ||= new Set(); this.sizeAttempts.add(id); waiting.set(id, row); } this.sizeObserver.unobserve(entry.target); }
      runSizeBatch();
    });
    for (const node of table.querySelectorAll('tr[data-row-id]')) this.sizeObserver.observe(node);
  }

  pickSection() {
    const selection = this.picks?.tasks?.[this.taskId];
    if (!selection?.pick) return h('section', { class: 'stack' }, h('h2', null, T.pickTitle),
      h('p', { class: 'muted' }, this.picks == null || this.picks.error ? T.picksUnavailable : T.researching));
    const pick = selection.pick;
    if (this.pickCollapsed && !this.pickExpanded) return h('section', { class: 'media-pick-bar' }, h('span', { class: 'label' }, T.curated), h('a', { href: modelAddress(pick.id) }, this.name(pick.id)), h('button', { type: 'button', onclick: () => { this.pickExpanded = true; this.drawTask(); } }, T.showPicks));
    const contenders = (key, label) => (selection[key] || []).length ? h('div', { class: 'stack' }, h('h3', null, label),
      h('ul', { class: 'mp-list' }, selection[key].map((item) => h('li', null, h('a', { href: modelAddress(item.id) }, this.name(item.id)), this.sizes?.sizes[item.id] ? modelSize(this.sizes.sizes[item.id]) : null, h('p', { class: 'muted' }, item.why))))) : null;
    return h('section', { class: 'plate stack media-pick' }, h('h2', null, T.pickTitle),
      h('span', { class: 'label' }, T.curated), h('a', { class: 'mp-name', href: modelAddress(pick.id) }, this.name(pick.id)), this.sizes?.sizes[pick.id] ? modelSize(this.sizes.sizes[pick.id]) : null, h('p', null, pick.why),
      pick.machine_note ? h('div', null, h('h3', null, T.machineNote), h('p', { class: 'muted' }, pick.machine_note)) : null,
      selection.license_note ? h('div', null, h('h3', null, T.licenseNote), h('p', { class: 'muted' }, selection.license_note)) : null,
      h('div', { class: 'row' }, modelAction(this.models, pick.id, this.task.runnable)), contenders('alternatives', T.alternatives), contenders('newest', T.newest));
  }

  sourcesNote() {
    const notes = new Set();
    for (const list of this.now.values()) for (const [source, state] of Object.entries(list.sources || {})) {
      const name = T.sources[source === 'huggingface' ? 'hf' : source];
      if (state === 'no-token' && source === 'civitai') notes.add(T.sourceToken);
      else if (state === 'error') notes.add(T.sourceError(name || T.unknown));
    }
    return notes.size ? h('aside', { class: 'note' }, [...notes].map((text) => h('p', null, text))) : null;
  }
}
customElements.define('cab-media-task', CabMediaTask);
