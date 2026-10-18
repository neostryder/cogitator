export const SEARCH_T = {
  input: 'Search models', hint: 'Minus excludes. Quotes match a phrase. kind:lora filters a field.',
  save: '+ Save this view', reset: 'Reset', saveChanges: 'Save changes',
  views: 'Views', viewName: 'View name', saveName: 'Save view', cancel: 'Cancel', rename: 'Rename', duplicate: 'Duplicate', delete: 'Delete', pin: 'Pin', unpin: 'Unpin',
  modified: 'Modified', modifiedDot: '.', removeChip: (value) => `Remove ${value}`, editChip: (value) => `Edit ${value}`, removeGlyph: 'x', includeGlyph: '+', ascendingGlyph: ' ^', descendingGlyph: ' v',
  copyLink: 'Copy link to this search', copied: 'Link copied.', copyFailed: 'Could not copy the link.', download: 'Download views as JSON', import: 'Import views from JSON', badFile: 'Could not read this views file.', imported: 'Views imported.',
  up: 'Move up', down: 'Move down', sort: 'Sort', presetOrder: 'Preset order', ascending: 'Ascending', descending: 'Descending', close: 'Close', unknown: '-',
  invalidQuery: 'Check the quotes or field value.', invalidFile: 'Invalid preset file',
  approximate: 'No exact match. Showing approximate matches, best first.', hideApproximate: 'Hide approximate matches', empty: 'No models match. Try a shorter search or remove a filter.',
  model: 'Model and maker', source: 'Source', kind: 'Kind', downloads: 'Downloads', size: 'Size', likes: 'Likes', age: 'Age', action: 'Action', all: 'All',
  allNote: 'Search every source for this task.', catalogLoading: 'Searching the catalogs...', catalogUnavailable: 'Catalog search is unavailable.',
  catalogSort: 'Catalog order', catalogSorts: { best: 'Best first', downloads: 'Most downloaded', likes: 'Top rated', new: 'Newest' },
  loadingMore: 'Loading more...', loadedMore: (n) => `${n} loaded, more available.`, loadedEnd: (n) => `${n} loaded. End of results.`,
  loadedMatchMore: (n, loaded) => `${n} of ${loaded} loaded match, more available.`, loadedMatchEnd: (n, loaded) => `${n} of ${loaded} loaded match. End of results.`,
  hiddenFloors: (n) => `Hidden: low activity ${n}`, wontFit: (n) => `Won't fit ${n}`, separateQuants: 'Show quants as separate rows',
  quants: (n) => `+${n} quants`, quantizedCopies: 'Quantized copies',
  trending: 'Trending now', rising: 'Rising this month', newReleases: 'New releases', rank: (n) => `No. ${n} in this view`,
  sourceNames: { hf: 'Hugging Face', civitai: 'Civitai' }, kindNames: { base: 'base', finetune: 'fine-tune', lora: 'LoRA', other: 'other' },
  fitNames: { gpu: 'Fits graphics card', split: 'Shares main memory', cpu: 'Main memory only', no: "Won't fit", unknown: 'Fit not known' },
  columns: 'Columns', summary: (shown, total, order) => `${shown} of ${total} match. Exact matches shown. Sorted by ${order}.`, approximateSummary: (shown, total) => `${shown} of ${total} match. Approximate matches shown, best first.`,
  details: 'Model details', why: 'Why it matched', buildsFit: (name) => `Builds and fit on ${name}`, estimate: 'Fit is estimated from file sizes.', build: 'Build', fit: 'Fit', tags: 'Tags', license: 'License', baseModel: 'Base model', description: 'Description', sourcePage: 'Source page',
  facetSource: 'Source', facetKind: 'Kind', facetFit: 'Fit', facetAge: 'Age', ageUnder30: 'Under 30 days', age30to90: '30 to 90 days', ageOver90: 'Over 90 days',
  approximateWhy: 'Approximate match', matched: (field, value) => `Matched ${field}: ${value}.`,
  matchFields: { name: 'name', maker: 'maker', tag: 'tag', description: 'description', base: 'base model', license: 'license', kind: 'kind', source: 'source', also: 'other source', build: 'build', fit: 'fit', age: 'age', size: 'size', downloads: 'downloads', likes: 'likes' },
  sortNames: { downloads: 'Downloads', now: 'Trending score', rising: 'Rising score', new: 'Newest first' },
  searchAlso: 'Search also covers', fieldTags: 'Tags', fieldDescription: 'Description', fieldBaseModel: 'Base model', fieldLicense: 'License', chipTypes: { include: 'Included word', exclude: 'Excluded word', field: 'Field filter' },
};

const norm = (s) => String(s ?? '').normalize('NFD').replace(/[\u0300-\u036f]/g, '').toLowerCase();
const clone = (value) => JSON.parse(JSON.stringify(value));
const HIDDEN_FIELDS = ['tag', 'description', 'base', 'license'];
const FIELDS = ['kind', 'source', 'maker', 'tag', 'base', 'license', 'fit', 'age', 'size', 'downloads', 'likes'];
export const APPROXIMATE_MIN_SCORE = 0.30;
const facetId = (entry) => entry.id ?? entry.value;
const searchable = (row) => ({ name: [row.name], maker: [row.maker], tag: row.tags || [], description: [row.description], base: [row.base_model], license: [row.license], kind: [row.kind], source: [row.source], also: (row.also || []).flatMap((item) => [item.name, item.source]), build: [row.size?.build] });
const numeric = /^(<=|>=|<|>|=)?(\d+(?:\.\d+)?)(kb|mb|gb|tb|b)?$/i;
const chipText = (chip) => `${chip.type === 'exclude' ? '-' : chip.field ? chip.field + ':' : ''}${chip.phrase || /\s/.test(chip.value) ? `"${chip.value}"` : chip.value}`;

export function parseQuery(input) {
  const chips = [];
  for (const raw of String(input).match(/(?:[^\s"]|"[^"]*")+|"[^"]*$/g) || []) {
    if ((raw.match(/"/g) || []).length % 2) return { chips, error: SEARCH_T.invalidQuery };
    let value = raw;
    const exclude = value.startsWith('-');
    if (exclude) value = value.slice(1);
    const field = !exclude && value.match(/^([a-z]+):/i)?.[1].toLowerCase();
    if (field && !FIELDS.includes(field)) return { chips, error: SEARCH_T.invalidQuery };
    if (field) value = value.slice(field.length + 1);
    const phrase = value.startsWith('"') && value.endsWith('"');
    if (phrase) value = value.slice(1, -1);
    if (!value || value.includes('"') || field && ['age', 'size', 'downloads', 'likes'].includes(field) && (!numeric.test(value) || field !== 'size' && /[a-z]/i.test(value))) return { chips, error: SEARCH_T.invalidQuery };
    chips.push(field ? { type: 'field', field, value, phrase } : { type: exclude ? 'exclude' : 'include', value, phrase });
  }
  return { chips, error: null };
}
function compareNumber(actual, value, field) {
  const m = String(value).match(numeric);
  if (!m) return false;
  const units = { b: 1, kb: 1e3, mb: 1e6, gb: 1e9, tb: 1e12 };
  const target = Number(m[2]) * (field === 'size' ? units[(m[3] || 'b').toLowerCase()] : 1), op = m[1] || '=';
  return op === '<' ? actual < target : op === '<=' ? actual <= target : op === '>' ? actual > target : op === '>=' ? actual >= target : actual === target;
}
function enabledFields(row, options) { return Object.entries(searchable(row)).filter(([key]) => !HIDDEN_FIELDS.includes(key) || (options.searchAlso || HIDDEN_FIELDS).includes(key)); }
export function matchRow(row, query, options = {}) {
  const parsed = Array.isArray(query) ? { chips: query } : parseQuery(query);
  if (parsed.error) return false;
  const fields = searchable(row);
  return parsed.chips.every((chip) => {
    if (chip.type === 'field') {
      const f = chip.field;
      if (['age', 'size', 'downloads', 'likes'].includes(f)) { const actual = f === 'size' ? row.size?.bytes : f === 'age' ? row.age_days : row[f]; return actual != null && compareNumber(actual, chip.value, f); }
      return (f === 'fit' ? [row.size?.fit || 'unknown'] : fields[f] || []).some((v) => norm(v).includes(norm(chip.value)));
    }
    const found = enabledFields(row, options).some(([, values]) => values.some((v) => norm(v).includes(norm(chip.value))));
    return chip.type === 'exclude' ? !found : found;
  });
}
export function whyMatched(row, query, options = {}) {
  const why = [];
  for (const chip of (Array.isArray(query) ? query : parseQuery(query).chips).filter((c) => c.type !== 'exclude')) {
    const matches = chip.field ? [[chip.field]] : enabledFields(row, options).filter(([, values]) => values.some((v) => norm(v).includes(norm(chip.value))));
    for (const [key] of matches) { const reason = SEARCH_T.matched(SEARCH_T.matchFields[key], chip.value); if (!why.includes(reason)) why.push(reason); }
  }
  return why;
}
function facetMatch(row, entry, key) {
  if (!entry) return false;
  const name = entry.key || key, value = name === 'fit' ? row.size?.fit || 'unknown' : row[name];
  if (entry.min != null && (value == null || value < entry.min)) return false;
  if (entry.max != null && (value == null || value >= entry.max)) return false;
  return entry.exact === false || entry.value == null || value === entry.value;
}
function facetList(facets) { return Array.isArray(facets) ? facets : Object.entries(facets).map(([key, values]) => ({ key, values: values.map((value) => ({ value })) })); }
function matchesFilters(row, filters, facets) { return facetList(facets).every((facet) => !(filters[facet.key] || []).length || filters[facet.key].some((id) => facetMatch(row, facet.values.find((entry) => facetId(entry) === id), facet.key))); }
export function facetCounts(rows, query, filters = {}, facets = {}, options = {}) {
  const base = rows.filter((row) => matchRow(row, query, options));
  return Object.fromEntries(facetList(facets).map((facet) => [facet.key, Object.fromEntries(facet.values.map((entry) => {
    const id = facetId(entry), selected = filters[facet.key] || [], next = selected.includes(id) ? [id] : [...selected, id];
    return [id, base.filter((row) => matchesFilters(row, { ...filters, [facet.key]: next }, facets)).length];
  }))]));
}
export function sortRows(rows, sort = {}) {
  if (sort.key === 'server_order') return [...rows];
  const dir = sort.dir === 'desc' ? -1 : 1;
  return [...rows].sort((a, b) => { const left = a[sort.key], right = b[sort.key]; if (left == null || right == null) return left == null ? right == null ? 0 : 1 : -1; return (typeof left === 'string' ? left.localeCompare(String(right)) : left - right) * dir; });
}
export function applyPreset(rows, preset, facets = [], options = {}) {
  const chosen = rows.filter((r) => (!preset.window || preset.window === 'all' || r.windows?.includes(preset.window)) && matchRow(r, preset.query || [], options) && matchesFilters(r, preset.filters || {}, facets));
  const sort = preset.sort || { key: 'downloads', dir: 'desc' };
  return sort.key === 'window_order' ? chosen.sort((a, b) => (a.window_order?.[preset.window] ?? Infinity) - (b.window_order?.[preset.window] ?? Infinity)) : sortRows(chosen, sort);
}
function validChips(chips) { return Array.isArray(chips) && chips.every((c) => c && ['include', 'exclude', 'field'].includes(c.type) && typeof c.value === 'string' && c.value.length > 0 && c.value.length <= 200 && (c.type !== 'field' || FIELDS.includes(c.field))); }
function cleanChips(chips) { return chips.map((c) => ({ type: c.type, ...(c.type === 'field' ? { field: c.field } : {}), value: c.value, phrase: c.phrase === true })); }
function validFilters(filters) { return filters && typeof filters === 'object' && !Array.isArray(filters) && Object.values(filters).every((v) => Array.isArray(v) && v.every((s) => typeof s === 'string')); }
function validSort(sort) { return sort === null || sort && typeof sort.key === 'string' && ['asc', 'desc'].includes(sort.dir); }
function strings(value) { return Array.isArray(value) && value.every((s) => typeof s === 'string'); }
export function exportPresets(presets) { return JSON.stringify({ version: 1, presets: importPresets({ version: 1, presets: presets.filter((p) => !p.builtin) }) }, null, 2); }
export function importPresets(value) {
  const doc = typeof value === 'string' ? JSON.parse(value) : value;
  if (!doc || doc.version !== 1 || !Array.isArray(doc.presets) || doc.presets.length > 200) throw new Error(SEARCH_T.invalidFile);
  const ids = new Set();
  return doc.presets.map((p) => {
    if (!p || typeof p.id !== 'string' || !p.id || ids.has(p.id) || typeof p.label !== 'string' || !p.label.trim() || p.label.length > 100 || p.builtin || !validChips(p.query) || !validFilters(p.filters) || !validSort(p.sort) || !strings(p.columns) || p.window != null && !['now', 'rising', 'new', 'all'].includes(p.window)) throw new Error(SEARCH_T.invalidFile);
    ids.add(p.id);
    return { id: p.id, label: p.label.trim(), query: cleanChips(p.query), filters: clone(p.filters), sort: p.sort ? { key: p.sort.key, dir: p.sort.dir } : null, columns: [...new Set(p.columns)], builtin: false, ...(p.window ? { window: p.window } : {}), ...(p.pinned === true ? { pinned: true } : {}) };
  });
}
export function encodeUrlState(state) { return new URLSearchParams({ q: JSON.stringify(state.query || []), f: JSON.stringify(state.filters || {}), s: JSON.stringify(state.sort || null), p: state.preset || '', c: JSON.stringify(state.hiddenColumns || []), ...(state.columns ? { o: JSON.stringify(state.columns) } : {}), ...(state.window ? { w: state.window } : {}) }).toString(); }
export function decodeUrlState(search) {
  const p = new URLSearchParams(search.startsWith('?') ? search.slice(1) : search);
  const read = (key, fallback, valid) => { try { const value = JSON.parse(p.get(key) || ''); return valid(value) ? value : fallback; } catch { return fallback; } };
  return { query: read('q', [], validChips), filters: read('f', {}, validFilters), sort: read('s', null, validSort), preset: p.get('p') || '', hiddenColumns: read('c', [], strings), ...(p.has('o') ? { columns: read('o', [], strings) } : {}), ...(['now', 'rising', 'new', 'all'].includes(p.get('w')) ? { window: p.get('w') } : {}) };
}
function element(tag, text, className) { const node = document.createElement(tag); if (text != null) node.textContent = text; if (className) node.className = className; return node; }
function button(label, action, className) { const node = element('button', label, className); node.type = 'button'; node.onclick = action; return node; }
export function markedText(value, query, field) {
  const node = element('span'), text = String(value ?? ''), terms = query.filter((c) => c.type === 'include' || c.type === 'field' && c.field === field).map((c) => norm(c.value));
  const normalized = [], offsets = []; let offset = 0;
  for (const ch of text) { for (const unit of norm(ch)) { normalized.push(unit); offsets.push(offset); } offset += ch.length; } offsets.push(text.length);
  const folded = normalized.join(''), ranges = [];
  for (const term of terms.filter(Boolean)) for (let start = folded.indexOf(term); start >= 0; start = folded.indexOf(term, start + term.length)) ranges.push([offsets[start], offsets[start + term.length]]);
  ranges.sort((a, b) => a[0] - b[0]); const merged = [];
  for (const range of ranges) { const last = merged.at(-1); if (last && range[0] <= last[1]) last[1] = Math.max(last[1], range[1]); else merged.push(range); }
  let cursor = 0;
  for (const [start, end] of merged) { node.append(text.slice(cursor, start), element('mark', text.slice(start, end))); cursor = end; } node.append(text.slice(cursor)); return node;
}

const SearchTableBase = typeof HTMLElement === 'undefined' ? class {} : HTMLElement;
export class CabSearchTable extends SearchTableBase {
  initialize() {
    if (this.initialized) return;
    this.initialized = true;
    const keys = (this.columns || []).map((c) => c.key);
    this.presets = (this.presets || []).map((p) => ({ query: [], filters: {}, sort: { key: 'downloads', dir: 'desc' }, columns: keys, builtin: true, ...p }));
    this.storageKey = `cab.search.${location.hash.split('?')[0]}`;
    let saved;
    try { saved = JSON.parse(localStorage.getItem(this.storageKey)); if (saved) this.presets.push(...importPresets(saved).filter((p) => !this.presets.some((b) => b.id === p.id))); } catch {}
    this.activePreset ||= saved?.active || this.presets[0]?.id;
    const initialQuery = this.query;
    this.selectPreset(this.activePreset, false);
    if (initialQuery?.length) this.query = initialQuery;
    const params = new URLSearchParams(location.hash.split('?')[1] || '');
    if (['q', 'f', 's', 'p', 'c', 'o', 'w'].some((key) => params.has(key))) {
      const state = decodeUrlState(params.toString()); this.selectPreset(state.preset || this.activePreset, false);
      Object.assign(this, { query: state.query, filters: state.filters, sort: state.sort || this.sort, visibleColumns: state.columns || keys.filter((key) => !state.hiddenColumns.includes(key)), window: state.window || this.window });
    }
    this.semanticCache = new Map();
  }
  connectedCallback() {
    this.gone = false;
    this.render();
    this.notifyQuery();
    this.globalKey = (event) => {
      const typing = ['INPUT', 'TEXTAREA', 'SELECT'].includes(event.target?.tagName) || event.target?.isContentEditable;
      if (this.closeDetail) return;
      if (event.key === '/' && !typing) { event.preventDefault(); this.searchInput?.focus(); }
      if (typing) return;
      if (event.key === 's') { event.preventDefault(); this.sortOpen = !this.sortOpen; this.render(); this.sortMenu?.querySelector('button')?.focus(); }
      if (['j', 'k'].includes(event.key) && this.rowElements?.length) { event.preventDefault(); const current = this.rowElements.indexOf(document.activeElement), next = current < 0 ? event.key === 'j' ? 0 : this.rowElements.length - 1 : Math.max(0, Math.min(this.rowElements.length - 1, current + (event.key === 'j' ? 1 : -1))); this.rowElements[next].focus(); }
    };
    document.addEventListener('keydown', this.globalKey);
  }
  disconnectedCallback() { clearTimeout(this.debounce); this.pageObserver?.disconnect(); this.gone = true; this.closeDetail?.(); document.removeEventListener?.('keydown', this.globalKey); }
  preset() { return this.presets.find((p) => p.id === this.activePreset) || this.presets[0]; }
  snapshot() { return clone({ query: this.effectiveQuery(), filters: this.filters || {}, sort: this.sort || null, columns: this.visibleColumns || [], window: this.window || 'all' }); }
  selectPreset(id, refresh = true) {
    const p = this.presets.find((entry) => entry.id === id) || this.presets[0]; if (!p) return;
    this.activePreset = p.id; Object.assign(this, clone({ query: p.query, filters: p.filters, sort: p.sort, visibleColumns: p.columns, window: p.window || 'all' }));
    this.draft = ''; this.preview = []; this.hideApproximate = false; this.headerCycle = null;
    if (refresh) { this.changed(); this.dispatchEvent(new CustomEvent('presetchange', { detail: p })); }
  }
  persist() { try { localStorage.setItem(this.storageKey, JSON.stringify({ ...JSON.parse(exportPresets(this.presets)), active: this.activePreset })); } catch {} }
  changed(focus = false) { this.hideApproximate = false; this.syncUrl(); this.persist(); this.notifyQuery(); this.render(); if (focus) this.searchInput.focus(); }
  notifyQuery() {
    const query = this.effectiveQuery().filter((chip) => chip.type === 'include').map((chip) => chip.value).join(' ').trim();
    const active = this.effectiveQuery().length > 0 || !!this.draft?.trim();
    this.onsearchactivity?.(active);
    const key = `${this.activePreset}|${query}`;
    if (key === this.lastNotifiedQuery) return;
    this.lastNotifiedQuery = key;
    this.onquerychange?.(this.activePreset === 'all' ? query : null, this.effectiveQuery().length > 0);
  }
  nameForm(mode, preset) { this.naming = { mode, id: preset?.id }; this.nameDraft = mode === 'rename' ? preset.label : ''; this.render(); this.nameInput?.focus(); }
  newId() { this.nextId = (this.nextId || 0) + 1; return `view-${Date.now()}-${this.nextId}`; }
  saveNamed() {
    const label = this.nameInput.value.trim().slice(0, 100); if (!label) return;
    if (this.naming.mode === 'rename') { const p = this.presets.find((entry) => entry.id === this.naming.id); if (p && !p.builtin) p.label = label; }
    else { const p = this.naming.id ? this.presets.find((entry) => entry.id === this.naming.id) : this.snapshot(), id = this.newId(); this.presets.push({ ...clone(p), id, label, builtin: false, pinned: false }); this.selectPreset(id, false); }
    this.naming = null; this.changed();
  }
  sortColumn(key) {
    const step = this.headerCycle?.key === key ? this.headerCycle.step + 1 : 1;
    this.headerCycle = step < 3 ? { key, step } : null;
    this.sort = step < 3 ? { key, dir: step === 1 ? 'asc' : 'desc' } : clone(this.preset()?.sort || { key: 'downloads', dir: 'desc' });
    this.changed();
  }
  effectiveQuery() { return [...(this.query || []), ...(this.preview || [])]; }
  why(row) { return this.approximate ? [SEARCH_T.approximateWhy] : whyMatched(row, this.effectiveQuery(), { searchAlso: this.filters?.$searchAlso || HIDDEN_FIELDS }); }
  render() {
    this.initialize();
    const field = this.searchInput, typing = field && document.activeElement === field, caret = typing ? [field.selectionStart, field.selectionEnd] : null;
    this.pageObserver?.disconnect();
    const rows = this.rows || [], query = this.effectiveQuery(), preset = this.preset(), facets = this.facets || [], filters = this.filters || {}, options = { searchAlso: filters.$searchAlso || HIDDEN_FIELDS }, state = { ...this.snapshot(), query };
    const eligible = applyPreset(rows, { ...state, query: query.filter((c) => c.type !== 'include') }, facets, options);
    let matches = applyPreset(rows, state, facets, options);
    const plain = query.filter((c) => c.type === 'include'), queryKey = plain.map((c) => c.value).join(' '); this.currentSemanticKey = queryKey;
    const cached = this.semanticCache.get(queryKey);
    this.approximate = !matches.length && !!queryKey && cached?.available === true && !this.hideApproximate && eligible.some((row) => (cached.scores?.[row.id] || 0) >= APPROXIMATE_MIN_SCORE);
    if (this.approximate) matches = eligible.filter((r) => (cached.scores?.[r.id] || 0) >= APPROXIMATE_MIN_SCORE).sort((a, b) => cached.scores[b.id] - cached.scores[a.id]);
    this.replaceChildren();
    const tabs = element('nav', null, 'st-tabs'); tabs.setAttribute('aria-label', SEARCH_T.views);
    const modified = preset && JSON.stringify(state) !== JSON.stringify({ query: preset.query, filters: preset.filters, sort: preset.sort || null, columns: preset.columns, window: preset.window || 'all' });
    for (const p of [...this.presets].sort((a, b) => Number(!!b.pinned) - Number(!!a.pinned))) {
      const tab = button(p.label, () => this.selectPreset(p.id)); tab.setAttribute('aria-current', String(p.id === preset?.id));
      if (p.id === preset?.id && modified) { const dot = element('small', SEARCH_T.modifiedDot, 'st-modified'); dot.setAttribute('aria-label', SEARCH_T.modified); tab.append(dot); } tabs.append(tab);
    }
    tabs.append(button(SEARCH_T.save, () => this.nameForm('save'))); this.append(tabs);
    if (this.naming) {
      const form = element('form', null, 'st-name-form'), name = element('input'); name.value = this.nameDraft || ''; name.maxLength = 100; name.setAttribute('aria-label', SEARCH_T.viewName); name.placeholder = SEARCH_T.viewName; this.nameInput = name; name.oninput = () => { this.nameDraft = name.value; };
      form.onsubmit = (e) => { e.preventDefault(); this.saveNamed(); }; form.append(name, button(SEARCH_T.saveName, () => this.saveNamed()), button(SEARCH_T.cancel, () => { this.naming = null; this.render(); })); this.append(form);
    }
    const controls = element('div', null, 'st-controls');
    if (modified) controls.append(button(SEARCH_T.reset, () => this.selectPreset(preset.id)), button(SEARCH_T.saveChanges, () => { if (preset.builtin) this.nameForm('save'); else { Object.assign(preset, this.snapshot()); this.changed(); } }));
    if (preset && !preset.builtin) controls.append(button(preset.pinned ? SEARCH_T.unpin : SEARCH_T.pin, () => { preset.pinned = !preset.pinned; this.changed(); }), button(SEARCH_T.rename, () => this.nameForm('rename', preset)), button(SEARCH_T.duplicate, () => this.nameForm('duplicate', preset)), button(SEARCH_T.delete, () => { this.presets = this.presets.filter((p) => p !== preset); this.selectPreset(this.presets[0].id); }));
    const chips = element('div', null, 'st-chips');
    for (const [index, chip] of (this.query || []).entries()) {
      const group = element('span', null, `st-chip st-${chip.type}`), edit = button(`${chip.type === 'include' ? SEARCH_T.includeGlyph + ' ' : ''}${chipText(chip)}`, () => { this.query.splice(index, 1); this.draft = chipText(chip); this.preview = []; this.changed(true); }); edit.title = SEARCH_T.chipTypes[chip.type]; edit.setAttribute('aria-label', SEARCH_T.editChip(chipText(chip)));
      const remove = button(SEARCH_T.removeGlyph, () => { this.query.splice(index, 1); this.changed(true); }); remove.setAttribute('aria-label', SEARCH_T.removeChip(chipText(chip))); group.append(edit, remove); chips.append(group);
    }
    const input = element('input'); input.type = 'search'; input.placeholder = SEARCH_T.input; input.setAttribute('aria-label', SEARCH_T.input); if (input.style?.setProperty) input.style.setProperty('scroll-margin-top', 'var(--cab-sticky-offset, 5rem)'); input.value = this.draft || ''; this.searchInput = input;
    if (preset?.id === 'all') this.append(element('small', SEARCH_T.allNote, 'muted'));
    input.oninput = () => { this.draft = input.value; this.onsearchactivity?.(this.effectiveQuery().length > 0 || !!this.draft.trim()); clearTimeout(this.debounce); this.debounce = setTimeout(() => { const parsed = parseQuery(this.draft); this.preview = parsed.error ? [] : parsed.chips; this.queryError = parsed.error; this.syncUrl(); this.notifyQuery(); this.render(); this.searchInput.focus(); }, 150); };
    input.onkeydown = (event) => {
      if (event.key === 'Escape') { event.preventDefault(); clearTimeout(this.debounce); if (input.value) { this.draft = ''; this.preview = []; } else if (this.query.length) this.query = []; else this.closeDetail?.(); this.queryError = null; this.changed(true); return; }
      if (event.key === 'Backspace' && !input.value && this.query.length) { event.preventDefault(); this.draft = chipText(this.query.pop()); this.preview = []; this.changed(true); return; }
      if (event.key === 'Enter' || event.key === ' ') {
        const parsed = parseQuery(input.value); if (event.key === ' ' && (parsed.error || !input.value.trim())) return;
        event.preventDefault(); clearTimeout(this.debounce); if (parsed.error) { this.queryError = parsed.error; this.render(); this.searchInput.focus(); return; }
        this.query.push(...parsed.chips); this.draft = ''; this.preview = []; this.queryError = null; this.changed(true);
      }
    };
    this.append(controls, chips, input, element('small', this.queryError || SEARCH_T.hint));
    const facetRow = element('div', null, 'st-facets'), windowRows = applyPreset(rows, { window: this.window, sort: { key: 'downloads', dir: 'desc' } }), counts = facetCounts(windowRows, query, filters, facets, options);
    for (const facet of facets) {
      const group = element('div', null, 'st-facet'); group.append(element('span', facet.label));
      for (const entry of facet.values) {
        const id = facetId(entry), active = (filters[facet.key] || []).includes(id), count = counts[facet.key][id];
        const chip = button(`${entry.label} ${count}`, () => { const selected = filters[facet.key] || []; filters[facet.key] = active ? selected.filter((v) => v !== id) : [...selected, id]; this.changed(); }, `${active ? 'on' : ''}${count === 0 ? ' st-zero' : ''}`); chip.setAttribute('aria-pressed', String(active)); group.append(chip);
      } facetRow.append(group);
    }
    const hiddenFields = element('div', null, 'st-search-also'); hiddenFields.append(element('span', SEARCH_T.searchAlso));
    for (const [field, label] of [['tag', SEARCH_T.fieldTags], ['description', SEARCH_T.fieldDescription], ['base', SEARCH_T.fieldBaseModel], ['license', SEARCH_T.fieldLicense]]) {
      const toggle = element('input'); toggle.type = 'checkbox'; toggle.checked = options.searchAlso.includes(field); toggle.onchange = () => { filters.$searchAlso = toggle.checked ? [...options.searchAlso, field] : options.searchAlso.filter((v) => v !== field); this.changed(); }; const text = element('label'); text.append(toggle, label); hiddenFields.append(text);
    } this.append(facetRow, hiddenFields);
    controls.append(button(SEARCH_T.columns, () => { this.columnsOpen = !this.columnsOpen; this.render(); }), button(SEARCH_T.sort, () => { this.sortOpen = !this.sortOpen; this.render(); }));
    if (preset?.id === 'all') {
      const label = element('label', SEARCH_T.catalogSort), select = element('select');
      select.setAttribute('aria-label', SEARCH_T.catalogSort);
      for (const [value, text] of Object.entries(SEARCH_T.catalogSorts)) { const option = element('option', text); option.value = value; option.selected = value === (this.catalogSort || 'best'); select.append(option); }
      select.value = this.catalogSort || 'best';
      select.onchange = () => { this.catalogSort = select.value; this.sort = { key: 'server_order', dir: 'asc' }; this.headerCycle = null; this.oncatalogoptions?.({ sort: select.value }); this.changed(); };
      label.append(select); controls.append(label);
      const floors = button(SEARCH_T.hiddenFloors(this.catalogHidden || 0), () => { this.catalogFloors = this.catalogFloors === false; this.oncatalogoptions?.({ floors: this.catalogFloors }); this.render(); }, 'st-chip');
      floors.setAttribute('aria-pressed', String(this.catalogFloors === false));
      const fit = button(SEARCH_T.wontFit(rows.filter((row) => row.size?.fit === 'no').length), () => { this.filters.fit = (this.filters.fit || []).includes('no') || !this.filters.fit?.length ? ['gpu', 'split', 'cpu', 'unknown'] : []; this.changed(); }, 'st-chip');
      fit.setAttribute('aria-pressed', String(!!this.filters.fit?.length && !this.filters.fit.includes('no')));
      const fold = button(SEARCH_T.separateQuants, () => { this.catalogFold = this.catalogFold === false; this.oncatalogoptions?.({ fold: this.catalogFold }); this.render(); }, 'st-chip');
      fold.setAttribute('aria-pressed', String(this.catalogFold === false));
      controls.append(floors, fit, fold);
    }
    if (this.columnsOpen) {
      const menu = element('div', null, 'st-columns'), ordered = [...this.visibleColumns, ...(this.columns || []).map((c) => c.key).filter((key) => !this.visibleColumns.includes(key))];
      for (const key of ordered) {
        const col = this.columns.find((c) => c.key === key); if (!col) continue;
        const line = element('div'), toggle = element('input'); toggle.type = 'checkbox'; toggle.checked = this.visibleColumns.includes(key); toggle.onchange = () => { this.visibleColumns = toggle.checked ? [...this.visibleColumns, key] : this.visibleColumns.filter((v) => v !== key); this.changed(); }; const label = element('label'); label.append(toggle, col.label); line.append(label);
        for (const [delta, text] of [[-1, SEARCH_T.up], [1, SEARCH_T.down]]) { const move = button(text, () => { const index = this.visibleColumns.indexOf(key); [this.visibleColumns[index], this.visibleColumns[index + delta]] = [this.visibleColumns[index + delta], key]; this.changed(); }), index = this.visibleColumns.indexOf(key); move.disabled = index < 0 || index + delta < 0 || index + delta >= this.visibleColumns.length; move.setAttribute('aria-label', `${text}: ${col.label}`); line.append(move); } menu.append(line);
      } this.append(menu);
    }
    if (this.sortOpen) {
      this.sortMenu = element('div', null, 'st-sort'); this.sortMenu.append(button(SEARCH_T.presetOrder, () => { this.sort = clone(preset.sort); this.sortOpen = false; this.changed(); }));
      for (const col of (this.columns || []).filter((c) => c.key !== 'action')) for (const dir of ['asc', 'desc']) this.sortMenu.append(button(`${col.label}: ${dir === 'asc' ? SEARCH_T.ascending : SEARCH_T.descending}`, () => { this.sort = { key: col.key, dir }; this.sortOpen = false; this.changed(); })); this.append(this.sortMenu);
    }
    const order = this.sort?.key === 'window_order' ? SEARCH_T.sortNames[this.window] : this.columns?.find((c) => c.key === this.sort?.key)?.label;
    const loadedSummary = matches.length === rows.length ? this.nextCursor ? SEARCH_T.loadedMore(rows.length) : SEARCH_T.loadedEnd(rows.length) : this.nextCursor ? SEARCH_T.loadedMatchMore(matches.length, rows.length) : SEARCH_T.loadedMatchEnd(matches.length, rows.length);
    const summary = element('div', this.catalogLoading ? SEARCH_T.catalogLoading : this.catalogUnavailable && preset?.id === 'all' ? SEARCH_T.catalogUnavailable : preset?.id === 'all' ? this.catalogMoreLoading ? SEARCH_T.loadingMore : loadedSummary : this.approximate ? SEARCH_T.approximateSummary(matches.length, rows.length) : SEARCH_T.summary(matches.length, rows.length, order || SEARCH_T.presetOrder), 'st-summary'); summary.setAttribute('aria-live', 'polite'); this.append(summary);
    if (this.approximate) { const notice = element('div', SEARCH_T.approximate, 'note'); notice.append(button(SEARCH_T.hideApproximate, () => { this.hideApproximate = true; this.render(); })); this.append(notice); }
    if (!matches.length) this.append(element('div', SEARCH_T.empty, 'empty'));
    const table = element('table', null, 'media-trending'), head = element('thead'), tr = element('tr'), cols = this.visibleColumns.map((key) => this.columns.find((col) => col.key === key)).filter(Boolean);
    for (const col of cols) {
      const th = element('th'); th.scope = 'col'; if (col.key === 'action') th.textContent = col.label;
      else { const active = !this.approximate && this.sort?.key === col.key; th.setAttribute('aria-sort', active ? this.sort.dir === 'asc' ? 'ascending' : 'descending' : 'none'); th.append(button(col.label, () => this.sortColumn(col.key))); if (active) { const arrow = element('span', this.sort.dir === 'asc' ? SEARCH_T.ascendingGlyph : SEARCH_T.descendingGlyph); arrow.setAttribute('aria-hidden', 'true'); th.append(arrow); } } tr.append(th);
    } head.append(tr); table.append(head); const body = element('tbody'); this.rowElements = [];
    for (const row of matches) {
      const r = element('tr'); r.tabIndex = 0; r.setAttribute('data-row-id', row.id);
      for (const col of cols) { const td = element('td'); if (col.render) td.append(col.render(row, { query, approximate: this.approximate, why: this.why(row) })); else if (['name', 'maker'].includes(col.key)) td.append(markedText(row[col.key], query, col.key)); else td.textContent = String(row[col.key] ?? SEARCH_T.unknown); r.append(td); }
      r.onclick = (event) => { if (!event.target.closest?.('a, button, input')) this.openDetail(row, r); }; r.onkeydown = (event) => { if (event.key === 'Enter' && !event.target.closest?.('a, button, input')) { event.preventDefault(); this.openDetail(row, r); } }; body.append(r); this.rowElements.push(r);
    } table.append(body); const scroll = element('div', null, 'st-table-scroll'); scroll.append(table); this.append(scroll);
    if (preset?.id === 'all' && this.nextCursor && !this.catalogLoading && !this.catalogMoreLoading && globalThis.IntersectionObserver) {
      const sentinel = element('div', null, 'st-sentinel'); sentinel.style.minHeight = '1px'; scroll.append(sentinel);
      this.pageObserver = new IntersectionObserver((entries) => { if (entries.some((entry) => entry.isIntersecting)) this.onloadmore?.(); }, { rootMargin: '400px' });
      this.pageObserver.observe(sentinel);
    }
    const footer = element('div', null, 'st-footer'); footer.append(button(SEARCH_T.copyLink, async () => { this.syncUrl(); try { await navigator.clipboard.writeText(location.href); this.message = SEARCH_T.copied; } catch { this.message = SEARCH_T.copyFailed; } this.render(); }), button(SEARCH_T.download, () => this.downloadPresets()));
    const file = element('input'); file.type = 'file'; file.accept = 'application/json,.json'; file.setAttribute('aria-label', SEARCH_T.import);
    file.onchange = async () => { try { const imported = importPresets(await file.files[0].text()); for (const p of imported) { if (this.presets.some((old) => old.id === p.id)) p.id = this.newId(); this.presets.push(p); } this.persist(); this.message = SEARCH_T.imported; } catch { this.message = SEARCH_T.badFile; } this.render(); }; const label = element('label', SEARCH_T.import); label.append(file); footer.append(label); this.append(footer);
    if (this.message) { const status = element('div', this.message); status.setAttribute('role', 'status'); this.append(status); }
    if (typing) { this.searchInput.focus({ preventScroll: true }); this.searchInput.setSelectionRange?.(...caret); }
    if (!matches.length && queryKey && this.semanticHook && !this.semanticCache.has(queryKey) && plain.some((term) => !eligible.some((row) => matchRow(row, [term], options)))) {
      this.semanticCache.set(queryKey, { pending: true });
      Promise.resolve().then(() => this.semanticHook(queryKey, rows.slice(0, 200))).then((result) => { this.semanticCache.set(queryKey, { available: result?.available === true, scores: result?.scores || {} }); if (this.currentSemanticKey === queryKey && !this.gone) this.render(); }).catch(() => { this.semanticCache.set(queryKey, { available: false, scores: {} }); if (this.currentSemanticKey === queryKey && !this.gone) this.render(); });
    }
  }
  downloadPresets() { const url = URL.createObjectURL(new Blob([exportPresets(this.presets)], { type: 'application/json' })), link = element('a'); link.href = url; link.download = 'search-views.json'; link.click(); URL.revokeObjectURL(url); }
  openDetail(row, anchor) {
    this.closeDetail?.();
    const dialog = element('div', null, 'st-dialog'); dialog.setAttribute('role', 'dialog'); dialog.setAttribute('aria-modal', 'true'); dialog.setAttribute('aria-label', SEARCH_T.details); dialog.tabIndex = -1;
    dialog.append(button(SEARCH_T.close, () => this.closeDetail?.()), this.detail?.(row, anchor) || element('p', row.name || row.id)); document.body.append(dialog);
    if (typeof matchMedia !== 'undefined' && matchMedia('(min-width: 1100px) and (pointer: fine)').matches && anchor.getBoundingClientRect) {
      let rect = anchor.getBoundingClientRect();
      const width = dialog.getBoundingClientRect().width, height = dialog.getBoundingClientRect().height;
      if (rect.right + width + 12 > innerWidth - 16 && rect.left - width - 12 < 16 && anchor.children[0]?.getBoundingClientRect) rect = anchor.children[0].getBoundingClientRect();
      const right = rect.right + 12, left = rect.left - width - 12;
      dialog.style.left = `${right + width <= innerWidth - 16 ? right : left >= 16 ? left : Math.max(16, innerWidth - width - 16)}px`; dialog.style.top = `${Math.max(16, Math.min(rect.top, innerHeight - height - 16))}px`; dialog.style.transform = 'none';
    }
    const close = () => { dialog.remove(); document.removeEventListener?.('keydown', keydown); document.removeEventListener?.('click', outside); anchor.focus?.(); this.closeDetail = null; };
    const keydown = (event) => {
      if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); close(); }
      else if (event.key === 'Tab') {
        const focusable = [...dialog.querySelectorAll('button, a[href], input, select, textarea, [tabindex="0"]')].filter((node) => !node.disabled && !node.hidden), first = focusable[0], last = focusable.at(-1);
        if (!first) { event.preventDefault(); dialog.focus(); } else if (event.shiftKey && (document.activeElement === first || document.activeElement === dialog)) { event.preventDefault(); last.focus(); } else if (!event.shiftKey && (document.activeElement === last || document.activeElement === dialog)) { event.preventDefault(); first.focus(); }
      }
    };
    const outside = (event) => { if (!dialog.contains(event.target) && !anchor.contains(event.target)) close(); };
    this.closeDetail = close; document.addEventListener('keydown', keydown); document.addEventListener('click', outside); dialog.focus();
  }
  syncUrl() {
    const state = encodeUrlState({ query: this.effectiveQuery(), filters: this.filters, sort: this.sort, preset: this.activePreset, hiddenColumns: (this.columns || []).map((col) => col.key).filter((key) => !this.visibleColumns.includes(key)), columns: this.visibleColumns, window: this.window }), params = new URLSearchParams(location.hash.split('?')[1] || ''), next = new URLSearchParams(state);
    if (params.has('fixture')) next.set('fixture', params.get('fixture')); history.replaceState(null, '', location.hash.split('?')[0] + '?' + next.toString());
  }
}
if (typeof customElements !== 'undefined' && (!customElements.get || !customElements.get('cab-search-table'))) customElements.define('cab-search-table', CabSearchTable);
