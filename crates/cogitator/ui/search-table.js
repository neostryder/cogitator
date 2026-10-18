export const SEARCH_T = {
  input: 'Search models', hint: 'Minus excludes. Quotes match a phrase. kind:lora filters a field.',
  save: '+ Save this view', reset: 'Reset', saveChanges: 'Save changes',
  approximate: 'No exact match. Showing approximate matches, best first.',
  hideApproximate: 'Hide approximate matches', empty: 'No models match. Try a shorter search or remove a filter.',
  model: 'Model and maker', source: 'Source', kind: 'Kind', downloads: 'Downloads', size: 'Size', likes: 'Likes', age: 'Age', action: 'Action', all: 'All',
  columns: 'Columns', summary: (shown, total, order) => `${shown} of ${total} match. Exact matches shown. Sorted by ${order}.`,
  details: 'Model details', why: 'Why it matched', buildsFit: (name) => `Builds and fit on ${name}`, estimate: 'Fit is estimated from file sizes.', tags: 'Tags', license: 'License', baseModel: 'Base model', description: 'Description', sourcePage: 'Source page',
  facetSource: 'Source', facetKind: 'Kind', facetFit: 'Fit', facetAge: 'Age',
  ageUnder30: 'Under 30 days', age30to90: '30 to 90 days', ageOver90: 'Over 90 days',
  approximateWhy: 'Approximate match',
  matched: (field, value) => `Matched ${field}: ${value}.`,
  matchFields: { name: 'name', maker: 'maker', tag: 'tag', description: 'description', base: 'base model', license: 'license', kind: 'kind', source: 'source', also: 'other source', build: 'build' },
  sortNames: { downloads: 'Downloads', now: 'Trending score', rising: 'Rising score', new: 'Newest first' },
  searchAlso: 'Search also covers', fieldTags: 'Tags', fieldDescription: 'Description', fieldBaseModel: 'Base model', fieldLicense: 'License',
  chipTypes: { include: 'Included word', exclude: 'Excluded word', field: 'Field filter' },
};

const norm = (s) => String(s ?? '').normalize('NFD').replace(/[\u0300-\u036f]/g, '').toLocaleLowerCase();
const facetId = (entry) => entry.id ?? entry.value;
const APPROXIMATE_MIN_SCORE = 0.30;
const searchable = (row) => ({
  name: [row.name], maker: [row.maker], tag: row.tags || [], description: [row.description],
  base: [row.base_model], license: [row.license], kind: [row.kind], source: [row.source],
  also: (row.also || []).map((item) => item.name || item.source), build: [row.size?.build],
});

export function parseQuery(input) {
  const chips = [];
  const re = /"([^"\n]*)"|([^\s]+)/g;
  let match;
  while ((match = re.exec(String(input)))) {
    const raw = match[1] != null ? `"${match[1]}"` : match[2];
    if (raw.startsWith('"') && !raw.endsWith('"')) return { chips, error: 'Unclosed quote' };
    const phrase = raw.startsWith('"') && raw.endsWith('"');
    const value = phrase ? raw.slice(1, -1) : raw;
    const field = !phrase && value.includes(':') ? value.slice(0, value.indexOf(':')).toLowerCase() : null;
    const operand = field ? value.slice(value.indexOf(':') + 1) : value;
    if (field && !['kind', 'source', 'maker', 'tag', 'base', 'license', 'fit', 'age', 'size', 'downloads', 'likes'].includes(field)) {
      chips.push({ type: 'include', value });
    } else if (field) chips.push({ type: 'field', field, value: operand });
    else chips.push({ type: value.startsWith('-') ? 'exclude' : 'include', value: value.startsWith('-') ? value.slice(1) : value, phrase });
  }
  return { chips, error: null };
}

function compareNumber(actual, value, field) {
  const m = String(value).match(/^(<=|>=|<|>|=)?([\d.]+)(kb|mb|gb|tb|b)?$/i);
  if (!m) return false;
  const units = { b: 1, kb: 1e3, mb: 1e6, gb: 1e9, tb: 1e12 };
  const target = Number(m[2]) * (field === 'size' ? units[(m[3] || 'b').toLowerCase()] : 1);
  const op = m[1] || '=';
  return op === '<' ? actual < target : op === '<=' ? actual <= target : op === '>' ? actual > target : op === '>=' ? actual >= target : actual === target;
}

export function matchRow(row, query, options = {}) {
  const chips = Array.isArray(query) ? query : parseQuery(query).chips;
  const fields = searchable(row);
  for (const chip of chips) {
    if (chip.type === 'field') {
      const f = chip.field;
      if (['age', 'size', 'downloads', 'likes'].includes(f)) {
        const actual = f === 'size' ? row.size?.bytes : f === 'age' ? row.age_days : row[f];
        if (actual == null || !compareNumber(actual, chip.value, f)) return false;
        continue;
      }
      const values = f === 'fit' ? [row.size?.fit] : f === 'maker' ? fields.maker : fields[f] || [];
      if (!values.some((v) => norm(v).includes(norm(chip.value)))) return false;
      continue;
    }
    const candidates = Object.entries(fields).filter(([key]) => ['name', 'maker'].includes(key) || (options.searchAlso || ['tag', 'description', 'base', 'license']).includes(key));
    const found = candidates.some(([, values]) => values.some((v) => norm(v).includes(norm(chip.value))));
    if (chip.type === 'include' && !found || chip.type === 'exclude' && found) return false;
  }
  return true;
}

export function whyMatched(row, query) {
  const fields = searchable(row);
  const why = [];
  for (const chip of (Array.isArray(query) ? query : parseQuery(query).chips).filter((c) => c.type === 'include')) {
    for (const [key, values] of Object.entries(fields)) if (values.some((v) => norm(v).includes(norm(chip.value)))) {
      const label = SEARCH_T.matchFields[key] || key;
      why.push(SEARCH_T.matched(label, chip.value));
      break;
    }
  }
  return why;
}

export function facetCounts(rows, query, filters = {}, facets = {}) {
  const base = rows.filter((r) => matchRow(r, query));
  const out = {};
  for (const [name, values] of Object.entries(facets)) out[name] = Object.fromEntries(values.map((value) => {
    const active = filters[name] || [];
    const next = active.includes(value) ? active.filter((v) => v !== value) : [...active, value];
    return [value, base.filter((row) => (!next.length || next.includes(row[name])) && Object.entries(filters).every(([k, selected]) => k === name || !selected.length || selected.includes(row[k]))).length];
  }));
  return out;
}

export function sortRows(rows, sort) {
  const dir = sort.dir === 'desc' ? -1 : 1;
  return [...rows].sort((a, b) => (a[sort.key] ?? 0) < (b[sort.key] ?? 0) ? -dir : (a[sort.key] ?? 0) > (b[sort.key] ?? 0) ? dir : 0);
}

export function applyPreset(rows, preset) {
  const window = preset.window;
  const chosen = window && window !== 'all' ? rows.filter((r) => r.windows?.includes(window)) : rows;
  const sort = preset.sort || { key: 'downloads', dir: 'desc' };
  if (sort.key === 'window_order') return [...chosen].sort((a, b) => (a.window_order?.[window] ?? Infinity) - (b.window_order?.[window] ?? Infinity));
  return sortRows(chosen, sort);
}

export function exportPresets(presets) { return JSON.stringify({ version: 1, presets }, null, 2); }
export function importPresets(value) {
  const doc = typeof value === 'string' ? JSON.parse(value) : value;
  if (!doc || doc.version !== 1 || !Array.isArray(doc.presets)) throw new Error('Invalid preset file');
  return doc.presets.filter((p) => p && typeof p.id === 'string' && typeof p.label === 'string' && !p.builtin)
    .map((p) => ({ id: p.id, label: p.label, query: Array.isArray(p.query) ? p.query : [], filters: p.filters || {}, sort: p.sort || null, columns: Array.isArray(p.columns) ? p.columns : [], builtin: false }));
}

export function encodeUrlState(state) { return new URLSearchParams({ q: JSON.stringify(state.query || []), f: JSON.stringify(state.filters || {}), s: JSON.stringify(state.sort || null), p: state.preset || '', c: JSON.stringify(state.hiddenColumns || []) }).toString(); }
export function decodeUrlState(search) {
  const p = new URLSearchParams(search.startsWith('?') ? search.slice(1) : search);
  const read = (key, fallback) => { try { return JSON.parse(p.get(key) || ''); } catch { return fallback; } };
  return { query: read('q', []), filters: read('f', {}), sort: read('s', null), preset: p.get('p') || '', hiddenColumns: read('c', []) };
}

const SearchTableBase = typeof HTMLElement === 'undefined' ? class {} : HTMLElement;
export class CabSearchTable extends SearchTableBase {
  connectedCallback() {
    this.render();
    this.globalKey = (event) => {
      const target = event.target;
      if (event.key === '/' && !['INPUT', 'TEXTAREA', 'SELECT'].includes(target?.tagName) && !target?.isContentEditable) { event.preventDefault(); this.searchInput?.focus(); }
    };
    document.addEventListener('keydown', this.globalKey);
  }
  disconnectedCallback() { document.removeEventListener?.('keydown', this.globalKey); }
  render() {
    const rows = this.rows || [];
    const query = this.query || [];
    const searchAlso = this.searchAlso || ['tag', 'description', 'base', 'license'];
    const preset = (this.presets || []).find((p) => p.id === this.activePreset) || (this.presets || [])[0];
    const facets = this.facets || [];
    let matches = applyPreset(rows, { ...(preset || {}), sort: this.sort || preset?.sort }).filter((row) => matchRow(row, query, { searchAlso }) && facets.every((facet) => {
      const selected = this.filters?.[facet.key] || [];
      return !selected.length || selected.some((value) => facetMatch(row, facet.values.find((entry) => facetId(entry) === value)));
    }));
    const plainTerms = query.filter((chip) => chip.type === 'include' && !chip.field).map((chip) => chip.value);
    const queryKey = plainTerms.join(' ');
    const exactMatches = matches.length;
    const approximate = !exactMatches && queryKey && this.approximateKey === queryKey && this.approximateAvailable && !this.hideApproximate;
    if (approximate) matches = applyPreset(rows, { ...(preset || {}), sort: this.sort || preset?.sort }).filter((row) => facets.every((facet) => { const selected = this.filters?.[facet.key] || []; return !selected.length || selected.some((value) => facetMatch(row, facet.values.find((entry) => facetId(entry) === value))); }) && (this.approximateScores?.[row.id] ?? 0) >= APPROXIMATE_MIN_SCORE).sort((a, b) => this.approximateScores[b.id] - this.approximateScores[a.id]);
    const cols = this.columns || [];
    this.replaceChildren();
    const tabs = document.createElement('nav'); tabs.className = 'st-tabs';
    for (const p of this.presets || []) { const b = document.createElement('button'); b.type = 'button'; b.textContent = p.label; b.setAttribute('aria-current', String(p.id === preset?.id)); b.onclick = () => { this.activePreset = p.id; this.sort = p.sort; this.syncUrl(); this.render(); this.dispatchEvent(new CustomEvent('presetchange', { detail: p })); }; tabs.append(b); }
    const input = document.createElement('input'); input.type = 'search'; input.placeholder = SEARCH_T.input; input.setAttribute('aria-label', SEARCH_T.input); input.value = this.draft || ''; this.searchInput = input;
    input.oninput = () => { this.draft = input.value; };
    input.onkeydown = (event) => {
      if (event.key === 'Escape') { if (input.value) { input.value = ''; this.draft = ''; } else if (query.length) { this.query = []; this.syncUrl(); this.render(); } else this.closeDetail?.(); return; }
      if (event.key === 'Backspace' && !input.value && query.length) { const last = query.at(-1); this.query = query.slice(0, -1); this.draft = last.field ? `${last.field}:${last.value}` : `${last.type === 'exclude' ? '-' : ''}${last.phrase ? `"${last.value}"` : last.value}`; this.syncUrl(); this.render(); this.searchInput?.focus(); return; }
      if (event.key === 'Enter' || event.key === ' ') { const parsed = parseQuery(input.value); if (parsed.chips.length) { this.query = [...query, ...parsed.chips]; input.value = ''; this.draft = ''; this.syncUrl(); this.render(); } }
    };
    const chips = document.createElement('div'); chips.className = 'st-chips';
    for (const chip of query) { const b = document.createElement('button'); b.type = 'button'; b.className = `st-chip st-${chip.type}`; b.textContent = `${chip.type === 'exclude' ? '-' : '+'} ${chip.value} x`; b.title = SEARCH_T.chipTypes[chip.type]; b.onclick = () => { this.query = query.filter((c) => c !== chip); this.syncUrl(); this.render(); }; chips.append(b); }
    const hint = document.createElement('small'); hint.textContent = SEARCH_T.hint;
    const facetRow = document.createElement('div'); facetRow.className = 'st-facets';
    for (const facet of facets) {
      const group = document.createElement('div'); group.className = 'st-facet';
      const label = document.createElement('span'); label.textContent = facet.label; group.append(label);
      for (const entry of facet.values) {
        const id = facetId(entry);
        const active = (this.filters?.[facet.key] || []).includes(id);
        const count = rows.filter((row) => matchRow(row, query, { searchAlso }) && facets.filter((other) => other.key !== facet.key).every((other) => {
          const selected = this.filters?.[other.key] || [];
          return !selected.length || selected.some((value) => facetMatch(row, other.values.find((item) => facetId(item) === value)));
        }) && facetMatch(row, entry)).length;
        const button = document.createElement('button'); button.type = 'button'; button.className = active ? 'on' : ''; button.textContent = `${entry.label} ${count}`;
        button.onclick = () => { this.filters ||= {}; const selected = this.filters[facet.key] || []; this.filters[facet.key] = active ? selected.filter((value) => value !== id) : [...selected, id]; this.syncUrl(); this.render(); };
        group.append(button);
      }
      facetRow.append(group);
    }
    const hiddenFields = document.createElement('div'); hiddenFields.className = 'st-search-also';
    const hiddenLabel = document.createElement('span'); hiddenLabel.textContent = SEARCH_T.searchAlso; hiddenFields.append(hiddenLabel);
    for (const [field, label] of [['tag', SEARCH_T.fieldTags], ['description', SEARCH_T.fieldDescription], ['base', SEARCH_T.fieldBaseModel], ['license', SEARCH_T.fieldLicense]]) {
      const toggle = document.createElement('input'); toggle.type = 'checkbox'; toggle.checked = searchAlso.includes(field); toggle.setAttribute('aria-label', label);
      toggle.onchange = () => { this.searchAlso = toggle.checked ? [...searchAlso, field] : searchAlso.filter((item) => item !== field); this.render(); };
      const text = document.createElement('label'); text.append(toggle, label); hiddenFields.append(text);
    }
    const order = this.sort?.key === 'window_order' ? SEARCH_T.sortNames[this.activePreset] : SEARCH_T.sortNames[this.sort?.key];
    const summary = document.createElement('div'); summary.className = 'st-summary'; summary.setAttribute('aria-live', 'polite'); summary.textContent = SEARCH_T.summary(matches.length, rows.length, order || SEARCH_T.sortNames.downloads);
    let notice = null;
    if (approximate) { notice = document.createElement('div'); notice.className = 'note'; notice.textContent = SEARCH_T.approximate; const hide = document.createElement('button'); hide.type = 'button'; hide.textContent = SEARCH_T.hideApproximate; hide.onclick = () => { this.hideApproximate = true; this.render(); }; notice.append(hide); }
    else if (!matches.length) { notice = document.createElement('div'); notice.className = 'empty'; notice.textContent = SEARCH_T.empty; }
    const table = document.createElement('table'); table.className = 'media-trending';
    const head = document.createElement('thead'); const tr = document.createElement('tr');
    for (const col of cols) { const th = document.createElement('th'); th.scope = 'col'; th.textContent = col.label; th.onclick = () => { this.sort = { key: col.key, dir: this.sort?.key === col.key && this.sort.dir === 'asc' ? 'desc' : 'asc' }; this.syncUrl(); this.render(); }; tr.append(th); }
    head.append(tr); table.append(head);
    const body = document.createElement('tbody');
    for (const row of sortRows(matches, this.sort || { key: 'downloads', dir: 'desc' })) { const r = document.createElement('tr'); r.tabIndex = 0; for (const col of cols) { const td = document.createElement('td'); if (col.render) td.append(col.render(row)); else td.textContent = String(row[col.key] ?? '-'); r.append(td); } r.onclick = (event) => { if (!event.target.closest?.('a, button')) this.openDetail(row, r); }; r.onkeydown = (event) => { if (event.key === 'Enter') this.openDetail(row, r); }; body.append(r); }
    table.append(body); this.append(tabs, chips, input, hint, facetRow, hiddenFields, summary); if (notice) this.append(notice); this.append(table);
    if (!exactMatches && queryKey && this.semanticHook && this.semanticQuery !== queryKey && !this.semanticSeen?.has(queryKey)) {
      this.semanticSeen ||= new Set(); this.semanticSeen.add(queryKey); this.semanticQuery = queryKey; this.hideApproximate = false;
      const eligible = applyPreset(rows, { ...(preset || {}), sort: this.sort || preset?.sort }).filter((row) => facets.every((facet) => { const selected = this.filters?.[facet.key] || []; return !selected.length || selected.some((value) => facetMatch(row, facet.values.find((entry) => facetId(entry) === value))); }));
      this.semanticHook(queryKey, eligible).then((result) => { if (this.semanticQuery !== queryKey) return; this.approximateKey = queryKey; this.approximateAvailable = result?.available === true; this.approximateScores = result?.scores || {}; this.render(); }).catch(() => { if (this.semanticQuery === queryKey) { this.approximateKey = queryKey; this.approximateAvailable = false; this.render(); } });
    }
  }
  openDetail(row, anchor) {
    if (!this.detail) return;
    this.closeDetail?.();
    const dialog = document.createElement('div'); dialog.className = 'st-dialog'; dialog.setAttribute('role', 'dialog'); dialog.setAttribute('aria-modal', 'true'); dialog.setAttribute('aria-label', SEARCH_T.details); dialog.tabIndex = -1;
    const content = this.detail(row, anchor);
    if (content) dialog.append(content);
    document.body.append(dialog);
    const close = () => { dialog.remove(); document.removeEventListener?.('keydown', keydown); document.removeEventListener?.('click', outside); anchor.focus?.(); this.closeDetail = null; };
    const keydown = (event) => { if (event.key === 'Escape') close(); else if (event.key === 'Tab') { const focusable = dialog.querySelectorAll('button, a, input, [tabindex="0"]'); if (!focusable.length) { event.preventDefault(); dialog.focus(); } } };
    const outside = (event) => { if (!dialog.contains?.(event.target)) close(); };
    this.closeDetail = close;
    document.addEventListener('keydown', keydown);
    document.addEventListener('click', outside);
    dialog.focus();
  }
  syncUrl() {
    const state = encodeUrlState({ query: this.query, filters: this.filters, sort: this.sort, preset: this.activePreset, hiddenColumns: this.hiddenColumns });
    const params = new URLSearchParams(location.hash.split('?')[1] || '');
    const fixture = params.get('fixture');
    const next = new URLSearchParams(state);
    if (fixture) next.set('fixture', fixture);
    history.replaceState(null, '', location.hash.split('?')[0] + '?' + next.toString());
  }
}
function facetMatch(row, entry) {
  if (!entry) return false;
  const value = entry.key === 'fit' ? row.size?.fit : row[entry.key];
  if (entry.min != null && (value == null || value < entry.min)) return false;
  if (entry.max != null && (value == null || value >= entry.max)) return false;
  return entry.exact === false || entry.value == null || value === entry.value;
}
if (typeof customElements !== 'undefined' && (!customElements.get || !customElements.get('cab-search-table'))) customElements.define('cab-search-table', CabSearchTable);
