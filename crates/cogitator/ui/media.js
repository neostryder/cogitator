// Media: the image, video and voice models installed on this machine, and (next) browsing and installing more, and the
// gallery of finished jobs. The server reads the shared model folders (/api/v1/media/models); this file only draws it.
// Everything is built with h(), so nothing from a model's own metadata is parsed as HTML.

import { h, api, apiBlob, bytes, toast } from '/ui/cabinet.js';

const EXTERNAL = { target: '_blank', rel: 'noopener noreferrer' };

// All sentences the page shows live here, so they can be edited in one place.
const T = {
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

class CabMedia extends HTMLElement {
  connectedCallback() {
    this.kind = 'all';
    this.query = '';
    this.base = '';
    this.sort = remember('cab.media.sort', 'name');
    this.mature = remember('cab.media.mature', '0') === '1';
    this.body = h('div');
    this.append(h('div', { class: 'stack' }, h('div', null, h('h1', null, T.title), h('p', { class: 'muted' }, T.lead)), this.body));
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
customElements.define('cab-media', CabMedia);
