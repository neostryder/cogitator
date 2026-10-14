// Discover: live search over Hugging Face, judged for this fleet. Each result says whether Cogitator can run it and how it
// would fit; the model page ranks the quants for one machine and one context size. The server does the judging
// (/api/v1/browse/*), this file only draws it. Everything is built with h(), so nothing from the network is parsed as HTML.

import { h, icon, api, mb, bytes, toast, refresh } from '/ui/cabinet.js';

const EXTERNAL = { target: '_blank', rel: 'noopener noreferrer' };

// All sentences the page shows live here, so they can be edited in one place.
const T = {
  title: 'Discover models',
  lead: 'Search Hugging Face. Cogitator checks each result against your machines and shows whether it runs, which quant to use, and how much of it fits on the GPU.',
  placeholder: 'Search models, or paste a Hugging Face URL',
  searching: 'Searching...',
  failed: 'The search failed:',
  retry: 'Try again',
  empty: 'Nothing matches this search with the current filters.',
  emptyHint: 'Remove a filter or two, or search for the model family by name.',
  hidden: (n) => `Your filters hide ${n} ${n === 1 ? 'result' : 'results'}.`,
  showHidden: 'Show them',
  more: 'Load more',
  noMore: 'Hugging Face has no more results for this search.',
  pickOne: 'Select a model to see the quant to run and how it fits on each of your machines.',
  back: 'Back to results',
  judgedFor: 'Judged for',
  context: 'Context',
  contextNote: 'A longer context needs more memory for the attention cache. This value is for planning, and the engine still runs at the context it is configured with.',
  exact: "Memory figures use this model's own layer and head counts from the file header.",
  rough: "Cogitator could not read the file header, so it estimates the cache size from the model's size.",
  recommended: 'Recommended',
  ladder: 'All quants, highest quality first',
  ladderNote: 'Quality ranks llama.cpp quants in general and was never measured on this model. Memory covers the weights, the vision projector, the attention cache at your context, and about 450 MB of working buffers.',
  machines: 'Your machines',
  pinTitle: 'Install',
  pinNote: "Pinning records the commit and each file's publisher hash. Nothing downloads until you approve it on the next page.",
  pinButton: 'Pin and review the install',
  pinned: 'Pinned. Review the install and approve it to start the download.',
  otherMachine: (name) => `You are checking the fit for ${name}. Install the model from that machine's own cabinet.`,
  openThere: (name) => `Open on ${name}`,
  inCatalog: (id) => `The catalog already has this repository as ${id}.`,
  seeCatalog: 'Go to the catalog',
  notServable: 'Cogitator cannot serve this repository.',
  builds: 'GGUF builds of this model',
  buildsNone: 'Cogitator found no GGUF build of this model on Hugging Face.',
  buildsLead: 'Other publishers convert models to GGUF so llama.cpp can run them. This list shows the builds of this model, most downloaded first.',
  newer: 'This family appears to have a newer release. Cogitator does not switch to it automatically.',
  replaced: 'The model card mentions a replacement or an end of support:',
  derived: (b) => `This publisher converted these files from ${b}. They are not the original authors' release.`,
  speech: 'This is a speech model. Cogitator has tested only some architectures (parakeet, Qwen3-ASR, MOSS), and an untested one may fail to start. Installing it is still safe.',
  shortcuts: 'Press / to search, the arrow keys to move, and Enter to open.',
};

const FORMATS = [['gguf', 'GGUF'], ['mlx', 'MLX'], ['safetensors', 'Safetensors'], ['all', 'All']];
const COMPAT = [['runs', 'Runs on my machines'], ['installable', 'Installable now'], ['all', 'Everything']];
const SORTS = [['relevance', 'Best match'], ['trending', 'Trending'], ['downloads', 'Most downloaded'], ['likes', 'Most liked'], ['updated', 'Recently updated'], ['created', 'Newest']];
const TASKS = [['', 'Any'], ['text-generation', 'Chat and text'], ['image-text-to-text', 'Vision'], ['feature-extraction', 'Embeddings'], ['automatic-speech-recognition', 'Speech to text']];
const SIZES = [['', 'Any size'], ['0-4', 'Up to 4B'], ['4-9', '4B to 9B'], ['9-20', '9B to 20B'], ['20-40', '20B to 40B'], ['40-', 'Over 40B']];
const FITS = [['any', 'Anything'], ['gpu', 'Fully on the GPU'], ['split', 'GPU, partly offloaded is fine']];
const AGES = [['', 'Any time'], ['30', 'Last month'], ['90', 'Last 3 months'], ['365', 'Last year']];
const CTXS = [2048, 4096, 8192, 16384, 32768, 65536, 131072, 262144];
const DEFAULTS = { format: 'gguf', compat: 'runs', task: '', sort: 'trending', picked: false, fit: 'any', host: '', ctx: 8192, size: '', updated: '', hide_gated: false };
const STORE_KEY = 'cab.discover';

const GLYPH = {
  search: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><circle cx="11" cy="11" r="6.5"/><path d="M16 16l4.5 4.5"/></svg>',
  close: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><path d="M6 6l12 12M18 6L6 18"/></svg>',
  back: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M15 5l-7 7 7 7"/></svg>',
  filter: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><path d="M4 6h16M7 12h10M10 18h4"/></svg>',
  down: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 4v12M6 11l6 6 6-6"/></svg>',
  heart: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"><path d="M12 20s-7-4.4-7-10a4 4 0 0 1 7-2.5A4 4 0 0 1 19 10c0 5.6-7 10-7 10z"/></svg>',
};

// ---- small helpers ----
function load() {
  try { return { ...DEFAULTS, ...JSON.parse(localStorage.getItem(STORE_KEY) || '{}') }; } catch (e) { return { ...DEFAULTS }; }
}
function persist(state) {
  try { localStorage.setItem(STORE_KEY, JSON.stringify(state)); } catch (e) { /* storage blocked: the filters last for this visit only */ }
}
const num = (n) => (n >= 1e6 ? (n / 1e6).toFixed(n >= 1e7 ? 0 : 1) + 'M' : n >= 1e3 ? (n / 1e3).toFixed(n >= 1e4 ? 0 : 1) + 'K' : String(n));
const ctxLabel = (c) => (c >= 1024 ? Math.round(c / 1024) + 'K' : String(c));
function ago(days) {
  if (days == null) return null;
  if (days < 1) return 'today';
  if (days < 45) return `${Math.round(days)} ${Math.round(days) === 1 ? 'day' : 'days'} ago`;
  if (days < 700) return `${Math.round(days / 30)} months ago`;
  return `${Math.round(days / 365)} years ago`;
}
const sizeLabel = (b) => (b == null ? null : b >= 1 ? (b % 1 ? b.toFixed(1) : b) + 'B' : Math.round(b * 1000) + 'M');
const sizeRange = (v) => { const [a, b] = v.split('-'); return { size_min: a || null, size_max: b || null }; };
function qs(params) {
  const u = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) if (v !== '' && v != null && v !== false) u.set(k, v === true ? '1' : v);
  return u.toString();
}
const TIERS = {
  gpu: ['ok', 'Fully on GPU'],
  split: ['warn', 'Partly on GPU'],
  cpu: ['quiet', 'CPU only'],
  no: ['bad', 'Will not fit'],
  unknown: ['quiet', 'Not known'],
};
function tierChip(tier, unified, pct) {
  const [kind, label] = TIERS[tier] || TIERS.unknown;
  const text = unified && tier === 'gpu' ? 'Fits in memory' : tier === 'split' && pct != null ? `${pct}% on GPU` : label;
  return h('span', { class: 'chip ' + kind }, text);
}

function seg(label, options, value, onchange) {
  return h('div', { class: 'seg', role: 'radiogroup', 'aria-label': label },
    options.map(([v, text]) => h('button', { type: 'button', role: 'radio', 'aria-checked': String(v === value), class: v === value ? 'on' : '', onclick: () => onchange(v) }, text)));
}
function chooser(label, options, value, onchange) {
  const sel = h('select', { 'aria-label': label, onchange: (e) => onchange(e.target.value) },
    options.map(([v, text]) => h('option', { value: v, selected: String(v) === String(value) }, text)));
  return h('label', { class: 'field tight' }, h('span', { class: 'label' }, label), sel);
}

/** The memory a quant needs, drawn as the share held on the GPU and the share left in system memory. */
function fitBar(a) {
  const pct = a.tier === 'gpu' ? 100 : a.tier === 'split' ? a.gpu_pct : 0;
  const title = a.tier === 'no' ? 'Does not fit' : `${pct}% on the GPU, ${100 - pct}% in system memory`;
  return h('div', { class: 'fitbar ' + a.tier, role: 'img', 'aria-label': title, title },
    h('i', { class: 'gpu', style: `width:${pct}%` }), h('i', { class: 'ram', style: `width:${100 - pct}%` }));
}

function quality(v) {
  const dots = Math.max(1, Math.round(v / 20));
  return h('span', { class: 'qual', title: `Quality rank ${v} of 100`, 'aria-label': `Quality ${v} of 100` }, [1, 2, 3, 4, 5].map((i) => h('i', { class: i <= dots ? 'on' : '' })));
}

function formatChips(card) {
  return card.formats.map((f) => h('span', { class: 'fmt ' + f.toLowerCase() }, f));
}

// ---- the page ----
class CabDiscover extends HTMLElement {
  connectedCallback() {
    this.state = load();
    this.q = '';
    this.items = [];
    this.next = null;
    this.hosts = [];
    this.hiddenCount = 0;
    this.status = 'idle';
    this.repo = null;
    this.detail = null;
    this.chosen = null;
    this.build();
    this.pane.replaceChildren(this.placeholder());
    this.onKey = (e) => this.keys(e);
    document.addEventListener('keydown', this.onKey);
    this.setRoute(this.getAttribute('repo') || '');
    this.search();
  }
  disconnectedCallback() {
    document.removeEventListener('keydown', this.onKey);
    this.ctl?.abort();
    this.dctl?.abort();
    this.io?.disconnect();
    clearTimeout(this.timer);
  }

  // -- layout --
  build() {
    this.input = h('input', { type: 'search', class: 'bigsearch', placeholder: T.placeholder, 'aria-label': 'Search models', spellcheck: 'false', autocomplete: 'off', enterkeyhint: 'search',
      oninput: (e) => this.typed(e.target.value), onkeydown: (e) => { if (e.key === 'Escape') { e.target.value = ''; this.typed(''); } } });
    this.spin = h('span', { class: 'spin', hidden: true, 'aria-hidden': 'true' });
    this.clear = h('button', { type: 'button', class: 'icon quiet', 'aria-label': 'Clear the search', hidden: true, onclick: () => { this.input.value = ''; this.typed(''); this.input.focus(); } }, icon(GLYPH.close));
    this.controls = h('div', { class: 'controls' });
    this.summary = h('div', { class: 'summary', 'aria-live': 'polite' });
    this.list = h('div', { class: 'results', role: 'list' });
    this.foot = h('div', { class: 'foot' });
    this.pane = h('aside', { class: 'pane', 'aria-label': 'Model details' });
    this.listWrap = h('section', { class: 'listcol' }, this.summary, this.list, this.foot);
    this.append(h('div', { class: 'stack disc' },
      h('div', null, h('h1', null, T.title), h('p', { class: 'muted lead' }, T.lead)),
      h('div', { class: 'searchrow' }, icon(GLYPH.search), this.input, this.spin, this.clear),
      this.controls,
      h('div', { class: 'cols' }, this.listWrap, this.pane)));
    this.drawControls();
  }

  drawControls() {
    const s = this.state;
    const set = (patch, redo = true) => { Object.assign(this.state, patch); persist(this.state); this.drawControls(); if (patch.host !== undefined || patch.ctx !== undefined) this.refit(); else if (redo) this.search(); };
    const hostOpts = (this.hosts.length ? this.hosts : [{ name: s.host || 'this machine' }]).map((x) => [x.name, x.name + (x.gpu ? ` (${x.gpu})` : x.backend && x.backend !== 'unknown' ? ` (${x.backend})` : '') + (x.up === false ? ' - offline' : '')]);
    const active = [s.task, s.size, s.updated, s.hide_gated, s.fit !== 'any'].filter(Boolean).length;
    const more = h('details', { class: 'more', open: active > 0 || this.moreOpen ? true : null, ontoggle: (e) => { this.moreOpen = e.target.open; } },
      h('summary', null, icon(GLYPH.filter), h('span', null, 'More filters'), active ? h('span', { class: 'count' }, active) : null),
      h('div', { class: 'morebox' },
        h('div', { class: 'tasks', role: 'group', 'aria-label': 'Kind of model' }, TASKS.map(([v, t]) => h('button', { type: 'button', class: 'pillbtn' + (s.task === v ? ' on' : ''), 'aria-pressed': String(s.task === v), onclick: () => set({ task: v }) }, t))),
        h('div', { class: 'selects' },
          chooser('Size', SIZES, s.size, (v) => set({ size: v })),
          chooser('Fits', FITS, s.fit, (v) => set({ fit: v })),
          chooser('Updated', AGES, s.updated, (v) => set({ updated: v })),
          h('label', { class: 'check' }, h('input', { type: 'checkbox', checked: s.hide_gated ? true : null, onchange: (e) => set({ hide_gated: e.target.checked }) }), h('span', null, 'Hide gated models')))));
    this.controls.replaceChildren(
      h('div', { class: 'ctlrow' },
        h('div', { class: 'grp' }, h('span', { class: 'label' }, 'Format'), seg('Format', FORMATS, s.format, (v) => set({ format: v }))),
        h('div', { class: 'grp' }, h('span', { class: 'label' }, 'Show'), seg('Compatibility', COMPAT, s.compat, (v) => set({ compat: v })))),
      h('div', { class: 'ctlrow' },
        chooser('Sort', SORTS, this.effectiveSort(), (v) => set({ sort: v, picked: true })),
        chooser(T.judgedFor, hostOpts, s.host || hostOpts[0][0], (v) => set({ host: v })),
        chooser(T.context, CTXS.map((c) => [c, ctxLabel(c)]), s.ctx, (v) => set({ ctx: Number(v) }))),
      more);
  }

  effectiveSort() {
    const s = this.state;
    if (s.picked) return s.sort;
    return this.q.trim() ? 'relevance' : s.sort === 'relevance' ? 'trending' : s.sort;
  }

  // -- the route and the keyboard --
  setRoute(repo) {
    this.classList.toggle('has-detail', !!repo);
    if (repo === (this.repo || '')) return;
    this.repo = repo || null;
    this.markCurrent();
    if (repo) this.openDetail(); else { this.dctl?.abort(); this.detail = null; this.pane.replaceChildren(this.placeholder()); }
  }
  placeholder() { return h('div', { class: 'plate empty hint' }, T.pickOne, h('p', { class: 'faint' }, T.shortcuts)); }
  markCurrent() {
    for (const a of this.list.querySelectorAll('a.mcard')) {
      if (a.dataset.repo === this.repo) a.setAttribute('aria-current', 'true'); else a.removeAttribute('aria-current');
    }
  }
  keys(e) {
    const typing = e.target.closest?.('input, select, textarea, [contenteditable]');
    if (e.key === '/' && !typing && !e.ctrlKey && !e.metaKey) { e.preventDefault(); this.input.focus(); this.input.select(); return; }
    if (e.key === 'Escape' && !typing && this.repo) { location.hash = '#/discover'; return; }
    if ((e.key === 'ArrowDown' || e.key === 'ArrowUp') && (e.target === this.input || this.list.contains(e.target))) {
      const cards = [...this.list.querySelectorAll('a.mcard')];
      if (!cards.length) return;
      const at = cards.indexOf(document.activeElement);
      const to = e.key === 'ArrowDown' ? (at < 0 ? 0 : Math.min(at + 1, cards.length - 1)) : (at <= 0 ? -1 : at - 1);
      e.preventDefault();
      if (to < 0) this.input.focus(); else cards[to].focus();
    }
  }

  // -- search --
  typed(value) {
    this.q = value;
    this.clear.hidden = !value;
    clearTimeout(this.timer);
    this.timer = setTimeout(() => { this.drawControls(); this.search(); }, 260);
  }
  params(cursor) {
    const s = this.state;
    const sz = sizeRange(s.size);
    return { q: this.q.trim(), format: s.format, compat: s.compat, task: s.task, sort: this.effectiveSort(), fit: s.fit, host: s.host, ctx: s.ctx,
      size_min: sz.size_min, size_max: sz.size_max, updated: s.updated, hide_gated: s.hide_gated, cursor, limit: 30 };
  }
  async search(more = false) {
    this.ctl?.abort();
    const ctl = this.ctl = new AbortController();
    this.status = 'loading';
    this.spin.hidden = false;
    if (!more) { this.items = []; this.next = null; this.drawList(); }
    try {
      const page = await api('/api/v1/browse/search?' + qs(this.params(more ? this.next : null)), { signal: ctl.signal });
      if (ctl.signal.aborted) return;
      const sig = JSON.stringify(page.hosts.map((x) => [x.name, x.up, x.gpu]));
      this.hostSig = sig;
      this.hosts = page.hosts;
      if (!this.state.host) this.state.host = page.host;
      this.items = more ? this.items.concat(page.items) : page.items;
      this.next = page.next;
      this.hiddenCount = (more ? this.hiddenCount : 0) + page.hidden;
      this.direct = page.direct;
      this.status = 'ready';
      this.error = null;
      if (page.direct && !more) location.hash = '#/discover/' + page.direct;
    } catch (e) {
      if (e.name === 'AbortError') return;
      this.status = 'error';
      this.error = e.message;
    }
    this.spin.hidden = true;
    if (this.status === 'ready' && this.hostSig !== this.drawnSig) { this.drawnSig = this.hostSig; this.drawControls(); }
    this.drawList();
  }
  /** The machine or the context changed: the same results need new fit estimates, and the open model a new analysis. */
  refit() {
    if (this.repo) this.openDetail(true);
    this.search();
  }

  drawList() {
    const rows = this.items.map((c) => this.card(c));
    if (this.status === 'loading' && !this.items.length) {
      this.list.replaceChildren(...[0, 1, 2, 3, 4].map(() => h('div', { class: 'mcard skel', 'aria-hidden': 'true' }, h('i'), h('i'), h('i'))));
      this.summary.replaceChildren();
      this.foot.replaceChildren();
      return;
    }
    this.list.replaceChildren(...rows);
    this.markCurrent();
    const sum = [];
    if (this.status === 'error') {
      sum.push(h('div', { class: 'note bad' }, `${T.failed} ${this.error}`, ' ', h('button', { type: 'button', class: 'link', onclick: () => this.search() }, T.retry)));
    } else if (this.status === 'ready') {
      if (!this.items.length && !this.direct) sum.push(h('div', { class: 'empty plate' }, h('p', null, T.empty), h('p', { class: 'faint' }, T.emptyHint)));
      if (this.hiddenCount) {
        sum.push(h('div', { class: 'hiddenline' }, h('span', null, T.hidden(this.hiddenCount)), ' ',
          this.state.compat !== 'all' ? h('button', { type: 'button', class: 'link', onclick: () => { Object.assign(this.state, { compat: 'all', fit: 'any', size: '', updated: '', hide_gated: false }); persist(this.state); this.drawControls(); this.search(); } }, T.showHidden) : null));
      }
    }
    this.summary.replaceChildren(...sum);
    this.foot.replaceChildren();
    this.io?.disconnect();
    if (this.status === 'ready' && this.next) {
      const btn = h('button', { type: 'button', onclick: () => this.search(true) }, icon(GLYPH.down), T.more);
      this.foot.append(btn);
      if ('IntersectionObserver' in window) {
        this.io = new IntersectionObserver((en) => { if (en[0].isIntersecting && this.status === 'ready') this.search(true); }, { rootMargin: '400px' });
        this.io.observe(btn);
      }
    } else if (this.status === 'ready' && this.items.length) {
      this.foot.append(h('p', { class: 'faint' }, T.noMore));
    }
  }

  fitLine(c) {
    const f = c.fit;
    const unified = this.hosts.find((x) => x.name === f?.host)?.unified;
    if (c.compat.level === 'incompatible') return h('div', { class: 'fitline dim' }, h('span', { class: 'chip bad' }, 'Not compatible'), h('span', { class: 'why' }, c.compat.reason));
    if (c.compat.level === 'hardware') return h('div', { class: 'fitline dim' }, h('span', { class: 'chip warn' }, 'No engine yet'), h('span', { class: 'why' }, c.compat.reason));
    if (!f) return h('div', { class: 'fitline dim' }, h('span', { class: 'why' }, 'The name gives no size. Open the model to see its files.'));
    const where = f.host;
    let text;
    if (f.tier === 'gpu') text = unified ? `${f.quant} fits in ${where}'s memory, about ${mb(f.need_mb)}.` : `${f.quant} fits fully on ${where}'s GPU at about ${mb(f.need_mb)}.`;
    else if (f.tier === 'split') text = `${f.quant} fits partly, with about ${f.gpu_pct}% on the GPU and the rest in system memory.`;
    else if (f.tier === 'cpu') text = `${f.quant} would run from system memory only.`;
    else if (f.tier === 'no') text = `Too large for ${where}, even at the smallest quant.`;
    else text = `${where} is offline, so there is no estimate.`;
    return h('div', { class: 'fitline' }, tierChip(f.tier, unified, f.gpu_pct), h('span', { class: 'why' }, text),
      f.tier === 'gpu' || f.tier === 'split' ? fitBar({ tier: f.tier, gpu_pct: f.gpu_pct }) : null);
  }

  card(c) {
    return h('a', { class: 'mcard' + (c.compat.level === 'incompatible' ? ' off' : ''), href: '#/discover/' + c.repo, role: 'listitem', 'data-repo': c.repo },
      h('div', { class: 'top' },
        h('div', { class: 'name' }, h('span', { class: 'author' }, c.author + '/'), h('b', null, c.name)),
        h('div', { class: 'tags' }, formatChips(c), c.traits.map((t) => h('span', { class: 'trait' }, t)), c.gated ? h('span', { class: 'trait gated', title: 'Needs an accepted license and an account token' }, 'gated') : null)),
      h('div', { class: 'meta' },
        c.params_b ? h('span', { class: 'size' }, sizeLabel(c.params_b)) : null,
        h('span', { title: 'Downloads' }, icon(GLYPH.down), num(c.downloads)),
        h('span', { title: 'Likes' }, icon(GLYPH.heart), num(c.likes)),
        c.age_days != null ? h('span', { title: 'Last updated' }, ago(c.age_days)) : null,
        c.license ? h('span', { class: 'lic' }, c.license) : null),
      this.fitLine(c));
  }

  // -- the model page --
  async openDetail(quiet) {
    this.dctl?.abort();
    const ctl = this.dctl = new AbortController();
    if (!quiet) this.pane.replaceChildren(h('div', { class: 'plate' }, h('div', { class: 'skel big' }, h('i'), h('i'), h('i'))));
    try {
      const d = await api('/api/v1/browse/model?' + qs({ repo: this.repo, host: this.state.host, ctx: this.state.ctx }), { signal: ctl.signal });
      if (ctl.signal.aborted) return;
      this.detail = d;
      const keep = this.chosen && d.analysis.find((v) => v.path === this.chosen && v.installable);
      this.chosen = (keep || d.analysis.find((v) => v.recommended && v.installable) || d.analysis.find((v) => v.installable))?.path || null;
      this.drawDetail();
    } catch (e) {
      if (e.name === 'AbortError') return;
      this.pane.replaceChildren(h('div', { class: 'plate' }, h('div', { class: 'note bad' }, e.message), h('a', { class: 'btn', href: '#/discover' }, T.back)));
    }
  }

  drawDetail() {
    const d = this.detail;
    const host = this.hosts.find((x) => x.name === d.host) || {};
    const unified = !!host.unified;
    const parts = [];
    parts.push(h('div', { class: 'dhead' },
      h('a', { class: 'btn back', href: '#/discover' }, icon(GLYPH.back), T.back),
      h('div', null,
        h('h2', { class: 'dname' }, d.repo.split('/')[1]),
        h('div', { class: 'row tight' }, h('a', { href: d.url, ...EXTERNAL }, d.repo.split('/')[0] + ' on Hugging Face'),
          d.formats.map((f) => h('span', { class: 'fmt ' + f.toLowerCase() }, f)), d.params_b ? h('span', { class: 'size' }, sizeLabel(d.params_b)) : null,
          h('span', { class: 'label' }, d.license), d.downloads != null ? h('span', { class: 'label' }, num(d.downloads) + ' downloads') : null))));
    if (d.summary) parts.push(h('p', { class: 'summarytext' }, d.summary));

    const rc = d.recency;
    const chips = [];
    const verdict = { fresh: ['ok', 'recently updated'], aging: ['warn', 'not updated this year'], stale: ['warn', 'not updated for over a year'], 'newer-exists': ['warn', 'a newer one exists'] }[rc.verdict];
    if (verdict) chips.push(h('span', { class: 'chip ' + verdict[0] }, verdict[1]));
    if (rc.age_days != null) chips.push(h('span', { class: 'muted' }, `Last updated ${ago(rc.age_days)}.`));
    if (chips.length) parts.push(h('div', { class: 'row' }, chips));
    if (rc.newer.length) parts.push(h('div', { class: 'note warn' }, T.newer, h('div', { class: 'row', style: 'margin-top:8px' }, rc.newer.map((n) => h('a', { class: 'btn', href: '#/discover/' + n.repo }, n.repo)))));
    if (rc.notes.length) parts.push(h('div', { class: 'note warn' }, T.replaced, rc.notes.map((n) => h('div', null, h('q', null, n)))));
    if (d.base_model) parts.push(h('p', { class: 'muted' }, T.derived(d.base_model)));
    if (d.kind === 'speech' || d.kind === 'speech-diarize') parts.push(h('div', { class: 'note' }, T.speech));

    if (!d.servable || !d.analysis.length) {
      parts.push(h('div', { class: 'note ' + (d.compat.level === 'hardware' ? 'warn' : 'bad') }, d.compat.reason || d.not_servable_reason || T.notServable));
      parts.push(this.builds(d));
      this.pane.replaceChildren(h('div', { class: 'stack tight' }, parts));
      this.markCurrent();
      return;
    }

    parts.push(this.recommendation(d, unified));
    parts.push(this.ladder(d, unified));
    parts.push(this.machines(d));
    parts.push(this.install(d, host));
    this.pane.replaceChildren(h('div', { class: 'stack tight' }, parts));
    this.markCurrent();
  }

  recommendation(d, unified) {
    const rec = d.recommendation;
    const v = d.analysis.find((x) => x.recommended);
    const top = d.analysis.find((x) => x.best_gpu);
    const step = d.analysis.find((x) => x.best_split);
    const cls = v ? (v.tier === 'gpu' ? 'ok' : v.tier === 'split' ? 'warn' : 'quiet') : 'bad';
    const facts = v ? h('dl', { class: 'facts mini' },
      h('dt', null, 'On disk'), h('dd', null, bytes(v.size)),
      h('dt', null, 'Memory needed'), h('dd', null, `${mb(v.need_mb)} at ${ctxLabel(d.ctx)} context`),
      h('dt', null, v.headroom_mb >= 0 ? 'Left over' : 'Short by'), h('dd', null, mb(Math.abs(v.headroom_mb))),
      v.tier === 'split' && v.total_layers ? [h('dt', null, 'Layers on the GPU'), h('dd', null, `${v.gpu_layers} of ${v.total_layers}`)] : null,
      h('dt', null, 'Expected speed'), h('dd', null, v.speed)) : null;
    return h('section', { class: 'plate rec ' + cls },
      h('div', { class: 'plate-head' }, h('h2', null, T.recommended), v ? tierChip(v.tier, unified, v.gpu_pct) : null),
      v ? h('div', { class: 'recname' }, h('b', null, v.quant), ' ', quality(v.quality)) : null,
      h('p', { class: 'reason' }, rec.reason),
      h('div', { class: 'recline' }, facts,
        h('div', { class: 'marks' },
          top ? h('div', { class: 'mark' }, h('span', { class: 'label' }, unified ? 'Highest that fits in memory' : 'Highest fully on the GPU'), h('b', null, top.quant)) : null,
          step ? h('div', { class: 'mark' }, h('span', { class: 'label' }, 'Next step up (partly offloaded)'), h('b', null, step.quant), h('span', { class: 'muted' }, ` about ${step.gpu_pct}% on the GPU`)) : null)));
  }

  ladder(d, unified) {
    const rows = d.analysis.map((v) => {
      const flags = [v.recommended ? h('span', { class: 'flag rec' }, 'Recommended') : null, v.best_gpu && !v.recommended ? h('span', { class: 'flag' }, unified ? 'Highest in memory' : 'Highest on GPU') : null, v.best_split ? h('span', { class: 'flag warn' }, 'Next up, partial') : null];
      const radio = h('input', { type: 'radio', name: 'variant', value: v.path, checked: this.chosen === v.path ? true : null, disabled: v.installable ? null : true, 'aria-label': `Choose ${v.quant}`,
        onchange: () => { this.chosen = v.path; this.ladderPick(); } });
      return h('label', { class: 'qrow ' + v.tier + (this.chosen === v.path ? ' chosen' : '') + (v.installable ? '' : ' locked'), 'data-path': v.path },
        radio,
        h('div', { class: 'qmain' },
          h('div', { class: 'qtop' }, h('b', { class: 'qname' }, v.quant), quality(v.quality), flags),
          fitBar(v),
          v.why_not ? h('div', { class: 'faint small' }, v.why_not) : null),
        h('div', { class: 'qnums' }, h('span', null, bytes(v.size)), h('span', { class: 'muted' }, mb(v.need_mb))),
        h('div', { class: 'qtier' }, tierChip(v.tier, unified, v.gpu_pct)));
    });
    const ctxSel = chooser(T.context, d.ctx_options.map((c) => [c, ctxLabel(c)]), d.ctx, (v) => { this.state.ctx = Number(v); persist(this.state); this.drawControls(); this.refit(); });
    return h('section', { class: 'plate' },
      h('div', { class: 'plate-head' }, h('h2', null, T.ladder), ctxSel),
      h('div', { class: 'qlist', role: 'radiogroup', 'aria-label': 'Quant to install' }, rows),
      h('p', { class: 'faint small' }, d.exact ? T.exact : T.rough, ' ', T.contextNote, ' ', T.ladderNote));
  }
  ladderPick() {
    for (const r of this.pane.querySelectorAll('.qrow')) r.classList.toggle('chosen', r.dataset.path === this.chosen);
    this.drawInstallVariant?.();
  }

  machines(d) {
    if (d.machines.length < 2) return null;
    const rows = d.machines.map((m) => h('tr', { class: m.host === d.host ? 'here' : '', tabindex: '0', onclick: () => this.judgeFor(m.host), onkeydown: (e) => { if (e.key === 'Enter') this.judgeFor(m.host); } },
      h('td', null, h('b', null, m.host), m.this_machine ? h('span', { class: 'faint' }, ' (this machine)') : null, m.up ? null : h('span', { class: 'chip bad' }, 'offline')),
      h('td', null, m.recommended ? h('b', null, m.recommended) : h('span', { class: 'muted' }, 'none')),
      h('td', null, m.recommended_tier ? tierChip(m.recommended_tier, this.hosts.find((x) => x.name === m.host)?.unified) : null),
      h('td', { class: 'hide-sm num' }, m.max_ctx ? ctxLabel(m.max_ctx) : '-'),
      h('td', { class: 'hide-sm muted small' }, m.note)));
    return h('section', { class: 'plate' },
      h('div', { class: 'plate-head' }, h('h2', null, T.machines), h('span', { class: 'label' }, 'tap a row to judge for it')),
      h('div', { class: 'scroll' }, h('table', null,
        h('thead', null, h('tr', null, h('th', null, 'Machine'), h('th', null, 'Pick'), h('th', null, 'Fit'), h('th', { class: 'hide-sm num' }, 'Longest on GPU'), h('th', { class: 'hide-sm' }, 'Why'))),
        h('tbody', null, rows))));
  }
  judgeFor(name) {
    this.state.host = name;
    persist(this.state);
    this.drawControls();
    this.refit();
  }

  install(d, host) {
    const self = this.hosts.find((x) => x.this_machine)?.name;
    const plate = h('section', { class: 'plate installbar' }, h('div', { class: 'plate-head' }, h('h2', null, T.pinTitle)));
    if (d.in_catalog) {
      plate.append(h('div', { class: 'note ok' }, T.inCatalog(d.in_catalog), ' ', h('a', { href: '#/models' }, T.seeCatalog)));
      return plate;
    }
    if (d.host !== self && host.url) {
      plate.append(h('p', { class: 'muted' }, T.otherMachine(d.host)), h('a', { class: 'btn primary', href: host.url.replace(/\/$/, '') + '/#/discover/' + d.repo, ...EXTERNAL }, T.openThere(d.host)));
      return plate;
    }
    if (d.host !== self) {
      plate.append(h('p', { class: 'muted' }, T.otherMachine(d.host)));
      return plate;
    }
    const idIn = h('input', { value: d.suggested_id, 'aria-label': 'Catalog id', pattern: '[a-z0-9][a-z0-9._-]*' });
    const titleIn = h('input', { value: d.suggested_title, 'aria-label': 'Title' });
    const chosenEl = h('div', { class: 'chosenline' });
    const btn = h('button', { class: 'primary', type: 'button', onclick: async () => {
      const v = d.analysis.find((x) => x.path === this.chosen);
      if (!v) return;
      const files = [{ path: v.path, sha256: v.sha256 }];
      if (d.mmproj && d.mmproj.sha256) files.push({ path: d.mmproj.path, sha256: d.mmproj.sha256 });
      btn.disabled = true;
      try {
        await api('/api/v1/pin', { method: 'POST', body: { repo: d.repo, revision: d.revision, id: idIn.value.trim(), title: titleIn.value.trim(), kind: d.kind, files, memory_mb: v.reserve_mb } });
        const req = await api('/v1/cogitator/installs', { method: 'POST', body: { catalog_id: idIn.value.trim() } });
        toast(T.pinned);
        refresh();
        location.hash = '#/approve/' + req.id;
      } catch (e) {
        toast(e.message, true);
        btn.disabled = false;
      }
    } }, T.pinButton);
    this.drawInstallVariant = () => {
      const v = d.analysis.find((x) => x.path === this.chosen);
      btn.disabled = !v;
      chosenEl.replaceChildren(v ? h('span', null, 'Installing ', h('b', null, v.quant), ` (${bytes(v.size)}, reserves ${v.reserve_mb ? mb(v.reserve_mb) : 'no GPU memory'}). `, v.tier === 'split' ? h('span', { class: 'chip warn' }, 'runs partly on CPU') : null) : h('span', { class: 'muted' }, 'Choose a quant above.'));
    };
    this.drawInstallVariant();
    plate.append(h('div', { class: 'stack tight' },
      chosenEl,
      d.mmproj ? h('p', { class: 'muted small' }, 'The vision projector ', h('span', { class: 'mono' }, d.mmproj.path), ' comes with it.') : null,
      h('details', null, h('summary', { class: 'label' }, 'Name it'),
        h('div', { class: 'row grow', style: 'margin-top:10px' }, h('label', { class: 'field' }, h('span', { class: 'label' }, 'Catalog id'), idIn), h('label', { class: 'field' }, h('span', { class: 'label' }, 'Title'), titleIn))),
      h('p', { class: 'faint small' }, T.pinNote),
      h('div', null, btn)));
    return plate;
  }

  builds(d) {
    const sec = h('section', { class: 'plate' }, h('div', { class: 'plate-head' }, h('h2', null, T.builds)));
    if (!d.builds.length) { sec.append(h('p', { class: 'muted' }, T.buildsNone)); return sec; }
    sec.append(h('p', { class: 'muted' }, T.buildsLead), h('div', { class: 'results inner', role: 'list' }, d.builds.map((c) => this.card(c))));
    return sec;
  }
}
customElements.define('cab-discover', CabDiscover);
