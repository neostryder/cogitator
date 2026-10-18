// Model page: one installed model with its bundle, samples, the other ways to get it (one row per variant), a compare view,
// and the LoRAs that fit. The server routes this reads are built in slices c3 (variants), c4 (profiles) and c6 (samples), so every
// call has a "not available yet" state. Everything is built with h(), so nothing from a model card is parsed as HTML.

import { h, api, apiBlob, bytes, toast, ApiError } from '/ui/cabinet.js';
import { FIXTURE_VARIANTS, MEDIA_T } from '/ui/fixtures.js';

const EXTERNAL = { target: '_blank', rel: 'noopener noreferrer' };
const MAX_COMPARE = 4;

// All sentences the page shows live here, so they can be edited in one place.
const T = {
  back: 'Back to media models',
  loading: 'Loading this model...',
  notFound: 'That model isn\'t installed on this machine.',
  failed: 'The model didn\'t load:',
  installed: 'Installed',
  sizeOnDisk: (b) => `${b} on disk`,
  bundle: 'Parts',
  present: 'found',
  missing: 'missing',
  wanted: (list) => `still needs ${list}`,
  bundleUnknown: 'Which parts this family needs isn\'t known yet.',
  bundleChecked: 'Matches the parts list for this family.',
  familyStatus: { tested: 'Tested on this machine', documented: "Per the maker's docs", claimed: 'Reported by others, untested here' },
  noDescription: 'The model card hasn\'t been read, so there\'s no description yet.',
  reading: 'Reading the model card...',
  readingLater: 'The card is still being read. This page will check back shortly.',
  profileOff: 'Card summaries can\'t be shown yet.',
  goodAt: 'Strengths',
  weakAt: 'Weaknesses',
  watchOut: 'Watch out for',
  nothing: 'Nothing noted.',
  use: 'Use this model',
  used: 'Will be used for the next job',
  makeSample: 'Make a test picture',
  sampleQueued: 'Your sample picture is in the queue.',
  sampleOff: 'This machine can\'t make samples yet.',
  openSource: 'Open the model\'s page',
  samples: 'Samples',
  samplesLead: 'Pictures from the model page are downloaded once and kept on this machine. A sample made here shows how the model does on your hardware.',
  noSamples: 'No samples yet.',
  preview: 'Preview from the model file',
  madeHere: 'Made here',
  show: 'Show',
  matureTile: 'Marked mature',
  variantsTitle: 'Other ways to get this model',
  variantsLead: 'Smaller quants, faster builds, and versions made by other people. Each row is one model and lists the quants it comes in. Versions that cannot run on this machine are hidden and counted at the bottom.',
  variantsLoading: 'Looking for variants...',
  variantsOff: 'The variants service is not running yet, so this list shows sample data for a different model. Do not install anything from it.',
  variantsFailed: 'Could not load the variants:',
  variantsNone: 'No other versions of this model were found.',
  kindLabel: 'Kind',
  sortLabel: 'Sort',
  kinds: { all: 'All', official: 'Official', quantized: 'Quants', finetune: 'Specialists' },
  relLabel: { official: 'Official', quantized: 'Quant', finetune: 'Specialist', merge: 'Merge', adapter: 'LoRA' },
  sorts: { pick: 'Recommended', downloads: 'Downloads', likes: 'Likes', newest: 'Newest' },
  pick: 'Recommended for you',
  pickBy: (name, maker) => `${name} by ${maker}`,
  cols: { rank: 'Rank', variant: 'Variant', kind: 'Kind', format: 'Format', size: 'Size', downloads: 'Downloads', likes: 'Likes', age: 'Age', specialty: 'Specialty' },
  tiers: (n) => `${n} ${n === 1 ? 'quant' : 'quants'}`,
  tiersTo: (a, b) => `${a} to ${b}`,
  taste: (w) => `Matches your taste: ${w}`,
  compare: 'Compare',
  comparing: 'Comparing',
  compareFull: `You can compare up to ${MAX_COMPARE} at once. Remove one to add another.`,
  get: 'Get',
  getHint: 'For now, this opens the source page. Installing in one tap comes in a later update.',
  hidden: (n) => `${n} hidden because ${n === 1 ? 'it cannot' : 'they cannot'} run on this machine.`,
  needs: { 'apple-silicon': 'Apple Silicon', android: 'Android', unity: 'Unity', other: 'another platform' },
  needCount: (n, name) => `${n} ${n === 1 ? 'needs' : 'need'} ${name}`,
  showHidden: 'Show them anyway',
  hideHidden: 'Hide them again',
  compareTitle: 'Side by side',
  compareLead: `Put up to ${MAX_COMPARE} versions next to each other. Switching the quant in a column updates its numbers, and a small mark tells you when a number was estimated, computed, or guessed from the card.`,
  compareEmpty: 'Nothing to compare yet. Press Compare on at least two rows above.',
  diffOnly: 'Only show differences',
  remove: 'Remove',
  rows: { kind: 'Kind', format: 'Format', size: 'Size on disk', memory: 'Memory at 1024 px', quality: 'Quality next to the official build', specialty: 'Specialty', downloads: 'Downloads', likes: 'Likes', age: 'Age', license: 'License' },
  missingValue: 'unknown',
  best: 'best',
  marks: { est: 'est', guess: 'guess', computed: 'computed' },
  tipEstSize: 'An estimate based on the quant. Once you install it, the real file size shows here.',
  tipEstMemory: 'Covers the weights and roughly 1.6 GB of working memory at a typical setting.',
  tipGuess: 'Guessed from this line in the model card:',
  compareNote: 'Tap or hover on a guess to read the line it came from. When nothing is known about a value, the cell says unknown.',
  lorasTitle: 'LoRAs that fit this model',
  lorasLead: 'Only LoRAs that fit this model appear here. Turn one on and it is used the next time you make a picture.',
  loraNone: 'None of your installed LoRAs fit this model yet. LoRAs you can get for it are listed below.',
  loraHidden: (n) => `${n} installed ${n === 1 ? 'LoRA does' : 'LoRAs do'} not fit this model and ${n === 1 ? 'is' : 'are'} hidden.`,
  fits: 'fits',
  unverified: 'unverified',
  apply: 'Apply to this model',
  applied: 'Applied. Tap to remove',
  appliedCount: (n) => `${n} applied`,
  availableLoras: 'LoRAs you can get for this model',
  trigger: 'Trigger words',
  downloadsWord: 'downloads',
  likesWord: 'likes',
  updated: (a) => `updated ${a}`,
  blurTitle: 'Mature samples',
  blurLead: 'Pictures the source marks as mature stay blurred until you choose to show them.',
  blurModes: { always: 'Always blur', ask: 'Blur, tap to show', off: 'Never blur' },
  blurLabel: 'Blur mature samples',
  runsNote: 'What this machine can run',
};

const store = { models: null, bundles: null };
const blobs = new Map();

function remember(key, fallback) {
  try { return localStorage.getItem(key) ?? fallback; } catch (e) { return fallback; }
}
function save(key, value) {
  try { localStorage.setItem(key, value); } catch (e) { /* storage blocked: the choice lasts until the page closes */ }
}

// ---- the routes this page reads, one function each ----
const route = {
  models: () => api('/api/v1/media/models').then((r) => r.models),
  bundles: () => api('/api/v1/media/bundles').then((r) => r.bundles),
  variants: (base) => api('/api/v1/media/variants?base=' + encodeURIComponent(base)),
  // Profiles are keyed by the plain repo id; the variants service prefixes Hugging Face ids with "hf:".
  profile: (id) => api('/api/v1/media/profile?id=' + encodeURIComponent(id.replace(/^hf:/, ''))),
  samples: (model) => api('/api/v1/media/samples?model=' + encodeURIComponent(model)),
  card: (id) => api('/api/v1/media/model-card?id=' + encodeURIComponent(id.startsWith('civitai:') ? id : 'hf:' + id)),
  render: (modelId) => api('/api/v1/media/samples/render', { method: 'POST', body: { model_id: modelId } }),
};
const missingRoute = (e) => e instanceof ApiError && (e.status === 404 || e.status === 405);

function blobOf(key, path) {
  if (!blobs.has(key)) blobs.set(key, apiBlob(path).catch(() => null));
  return blobs.get(key);
}

// ---- small formatters ----
const fmtN = (n) => (n == null ? T.missingValue : n >= 1000 ? (n / 1000).toFixed(n >= 100000 ? 0 : 1).replace('.0', '') + 'k' : String(n));
const gb = (n) => (n == null ? T.missingValue : (n / 1e9).toFixed(1) + ' GB');
function ageOf(iso) {
  if (!iso) return T.missingValue;
  const days = Math.max(0, Math.round((Date.now() - Date.parse(iso)) / 86400000));
  return days < 45 ? days + ' d' : Math.round(days / 30.4) + ' mo';
}
const days = (iso) => (iso ? Date.parse(iso) : 0);

// A profile list entry may be plain text or {text, source, confidence, quote}.
function entry(x) {
  if (typeof x === 'string') return { text: x, source: 'stated' };
  const raw = x.text ?? x.value;
  return { text: typeof raw === 'string' ? raw : '', source: x.source || 'stated', quote: x.quote, confidence: x.confidence };
}

// The profile's quality signals are field objects whose value is {kind, name, value, inherited_from, attribution}.
function qualityOf(p) {
  const sigs = Array.isArray(p?.quality_signals) ? p.quality_signals : [];
  const order = { leaderboard: 0, comparison_render: 1, maker_claim: 2 };
  const rows = sigs.map((f) => ({ f, s: f.value || f })).filter(({ s }) => s && s.name)
    .sort((a, b) => (order[a.s.kind] ?? 3) - (order[b.s.kind] ?? 3));
  if (!rows.length) return null;
  const { f, s } = rows[0];
  const val = s.value == null ? '' : typeof s.value === 'object' ? JSON.stringify(s.value) : String(s.value);
  return { text: val ? `${s.name}: ${val}` : s.name, source: f.source || 'stated', quote: f.quote };
}

// The mark beside a value: stated values carry none, computed ones say so, and a guess carries the sentence that supports it.
function markOf(source, quote) {
  if (source === 'inferred') {
    if (!quote) return null;
    return h('span', { class: 'mp-mark', tabindex: '0', title: `${T.tipGuess} "${quote}"` }, T.marks.guess);
  }
  if (source === 'computed') return h('span', { class: 'mp-mark', title: T.marks.computed }, T.marks.computed);
  return null;
}

function listBlock(title, items) {
  const rows = (items || []).map(entry).filter((x) => x.text && !(x.source === 'inferred' && !x.quote));
  return h('div', null,
    h('div', { class: 'label', style: 'margin-bottom:6px' }, title),
    rows.length
      ? h('ul', { class: 'mp-list' }, rows.map((x) => h('li', null, x.text, ' ', markOf(x.source, x.quote))))
      : h('span', { class: 'faint' }, T.nothing));
}

function tiersOf(v) {
  const t = [...(v.quant_tiers || [])].filter((x) => x.size_bytes != null).sort((a, b) => a.size_bytes - b.size_bytes);
  return t;
}
function sizeRange(v) {
  const t = tiersOf(v);
  if (!t.length) return T.missingValue;
  return t.length === 1 ? gb(t[0].size_bytes) : T.tiersTo(gb(t[0].size_bytes), gb(t[t.length - 1].size_bytes));
}
function formatLabel(v) {
  const n = (v.quant_tiers || []).length;
  const f = (v.formats || []).join(' / ');
  return n > 1 ? `${f || ''} ${T.tiers(n)}`.trim() : f || T.missingValue;
}
const requirement = (r) => (T.needs[r] ? r : 'other');
const KNOWN_SPECS = ['uncensored', 'abliterated', 'distilled', 'few-step', 'anime', 'photoreal', 'text-rendering', 'multilingual', 'roleplay'];
function specialties(v, profiles) {
  const p = profiles.get(v.id);
  if (p && Array.isArray(p.specializations)) return p.specializations.map((s) => (typeof s === 'string' ? s : s.tag || s.value?.tag || s.label)).filter(Boolean);
  return (v.tags || []).map((t) => t.toLowerCase()).filter((t) => KNOWN_SPECS.includes(t));
}

class CabModel extends HTMLElement {
  connectedCallback() {
    const [path, query = ''] = (location.hash.replace(/^#\/media\/model\//, '')).split('?');
    this.mid = decodeURIComponent(path);
    const q = new URLSearchParams(query);
    this.fixture = q.get('fixture') === '1' || /[?&]fixture=1/.test(location.search);
    this.state = {
      kind: 'all', sort: 'pick', showHidden: false, diff: false,
      compare: (q.get('c') || '').split(',').filter(Boolean).slice(0, MAX_COMPARE),
      tiers: Object.fromEntries((q.get('t') || '').split(',').map((x) => x.split('~')).filter((x) => x.length === 2).map(([id, i]) => [id, Number(i) || 0])),
      blur: remember('cab.media.blur', 'ask'),
      reveal: false,
      applied: this.loadApplied(),
    };
    this.runs = remember('cab.media.runs', '').split(',').filter(Boolean);
    this.profiles = new Map();
    this.variants = null;
    this.variantsState = 'loading';
    this.samples = null;
    this.body = h('div', { class: 'stack' });
    this.append(this.body);
    this.body.append(h('div', { class: 'empty' }, T.loading));
    this.load();
  }

  disconnectedCallback() {
    clearTimeout(this.retry);
    this.gone = true;
  }

  loadApplied() {
    try { return JSON.parse(localStorage.getItem('cab.media.loras.' + this.mid) || '[]'); } catch (e) { return []; }
  }

  async load() {
    try {
      [store.models, store.bundles] = await Promise.all([route.models().catch((e) => {
        if (this.remoteId()) return [];
        throw e;
      }), route.bundles().catch(() => [])]);
    } catch (e) {
      this.body.replaceChildren(h('div', { class: 'note bad' }, `${T.failed} ${e.message}`));
      return;
    }
    this.model = store.models.find((m) => m.id === this.mid || m.repo === this.mid || (this.mid.startsWith('civitai:') && String(m.civitai?.model_id) === this.mid.split(':')[1]));
    if (!this.model) {
      if (this.remoteId()) return this.loadRemote();
      this.body.replaceChildren(this.crumb(), h('div', { class: 'note' }, T.notFound));
      return;
    }
    this.mid = this.model.id;
    this.state.applied = this.loadApplied();
    this.bundle = (store.bundles || []).find((b) => b.model_id === this.mid);
    this.base = this.model.repo || this.model.base || this.model.name;
    this.draw();
    this.loadVariants();
    this.loadSamples();
    this.loadProfile(this.base, true);
  }

  remoteId() {
    return /^civitai:\d+(?::\d+)?$/.test(this.mid) || /^[^/:]+\/[^/]+$/.test(this.mid);
  }

  async loadRemote() {
    const fallback = this.fixture ? FIXTURE_VARIANTS.variants.find((v) => v.id.replace(/^hf:/, '') === this.mid) : null;
    const card = this.fixture ? null : await route.card(this.mid).catch(() => null);
    if (this.gone) return;
    const variant = card?.variant || fallback;
    const url = this.mid.startsWith('civitai:') ? 'https://civitai.com/models/' + this.mid.split(':')[1] : 'https://huggingface.co/' + this.mid;
    this.body.replaceChildren(this.crumb(), h('section', { class: 'plate stack' },
      h('h1', null, variant?.name || this.mid), h('p', { class: 'muted' }, MEDIA_T.taskNotInstalled),
      h('a', { class: 'btn', href: url, ...EXTERNAL }, T.openSource)));
  }

  async loadVariants() {
    try {
      this.variants = this.fixture ? FIXTURE_VARIANTS : await route.variants(this.base);
      this.variantsState = this.fixture ? 'fixture' : 'ok';
    } catch (e) {
      if (missingRoute(e)) {
        this.variants = FIXTURE_VARIANTS;
        this.variantsState = 'fixture';
      } else {
        this.variantsState = 'error:' + e.message;
      }
    }
    if (this.gone) return;
    for (const v of (this.variants?.variants || []).slice(0, 12)) this.loadProfile(v.id, false);
    this.draw();
  }

  async loadSamples() {
    try { this.samples = (await route.samples(this.mid)).samples || []; } catch (e) { this.samples = []; }
    if (!this.gone) this.draw();
  }

  async loadProfile(id, main, attempt = 0) {
    if (this.fixture) return;
    try {
      const p = await route.profile(id);
      if (p && (p.state === 'queued' || p.status === 'queued' || p.queued)) throw Object.assign(new Error('queued'), { queued: true });
      this.profiles.set(id, p);
      if (main) this.profileState = 'ok';
    } catch (e) {
      if (e.queued || (e instanceof ApiError && e.status === 202)) {
        if (main) this.profileState = 'queued';
        if (attempt < 12 && !this.gone) this.retry = setTimeout(() => this.loadProfile(id, main, attempt + 1), 5000);
      } else if (main) {
        this.profileState = missingRoute(e) ? 'off' : 'off';
      }
    }
    if (!this.gone) this.draw();
  }

  setState(patch) {
    Object.assign(this.state, patch);
    this.syncAddress();
    this.draw();
  }

  syncAddress() {
    const q = new URLSearchParams();
    if (this.state.compare.length) q.set('c', this.state.compare.join(','));
    const picked = Object.entries(this.state.tiers).filter(([id, i]) => i > 0 && this.state.compare.includes(id));
    if (picked.length) q.set('t', picked.map(([id, i]) => id + '~' + i).join(','));
    if (this.fixture) q.set('fixture', '1');
    const s = q.toString();
    history.replaceState(null, '', '#/media/model/' + encodeURIComponent(this.mid) + (s ? '?' + s : ''));
  }

  crumb() {
    return h('div', null, h('a', { href: '#/media' }, '< ' + T.back));
  }

  draw() {
    if (!this.model) return;
    const y = window.scrollY;
    this.body.replaceChildren(
      this.crumb(), this.hero(), this.variantsSection(), this.compareSection(), this.lorasSection(), this.blurSection());
    window.scrollTo(0, y);
    this.watchSamples();
  }

  // ---- header ----
  hero() {
    const m = this.model;
    const p = this.profiles.get(this.base);
    const fam = this.bundle?.family;
    const chips = [
      h('span', { class: 'chip ok' }, T.installed),
      h('span', { class: 'chip quiet' }, m.kind),
      m.base ? h('span', { class: 'chip quiet' }, m.base) : null,
      fam ? h('span', { class: 'chip ' + (fam.status === 'tested' ? 'ok' : 'quiet') }, T.familyStatus[fam.status] || fam.status) : null,
      m.nsfw ? h('span', { class: 'chip warn' }, 'mature') : null,
    ];
    const desc = p?.difference
      ? h('p', { class: 'mp-lead' }, entry(p.difference).text, ' ', markOf(entry(p.difference).source, entry(p.difference).quote))
      : h('p', { class: 'mp-lead muted' }, this.profileState === 'queued' ? T.readingLater : this.profileState === 'off' || this.fixture ? T.profileOff : T.noDescription);
    return h('section', { class: 'mp-hero' },
      h('div', { class: 'stack mp-hero-main' },
        h('div', { class: 'row', style: 'gap:8px' }, chips),
        h('h1', null, m.name),
        h('div', { class: 'muted mono' }, [m.author, T.sizeOnDisk(bytes(m.size)), m.repo ? 'Hugging Face' : m.civitai ? 'Civitai' : null].filter(Boolean).join('  -  ')),
        desc,
        this.bundlePlate(),
        h('div', { class: 'mp-three' },
          listBlock(T.goodAt, p?.good_at), listBlock(T.weakAt, p?.weak_at), listBlock(T.watchOut, p?.watch_out)),
        h('div', { class: 'row' },
          h('button', { type: 'button', class: 'primary', onclick: () => { save('cab.media.use', this.mid); toast(T.used); } }, T.use),
          h('button', { type: 'button', onclick: () => this.makeSample() }, T.makeSample),
          this.sourceUrl() ? h('a', { class: 'btn', href: this.sourceUrl(), ...EXTERNAL }, T.openSource) : null)),
      this.samplesPlate());
  }

  sourceUrl() {
    const m = this.model;
    if (m.civitai) return `https://civitai.com/models/${m.civitai.model_id}?modelVersionId=${m.civitai.version_id}`;
    return m.repo ? 'https://huggingface.co/' + m.repo : null;
  }

  bundlePlate() {
    const b = this.bundle;
    if (!b) return null;
    const parts = (b.parts || []).map((s) => [
      h('span', null, s.label),
      s.file_id
        ? h('span', { class: 'chip ok', title: s.file_name || '' }, T.present)
        : h('span', { class: 'chip warn', title: (s.wanted || []).join(', ') }, T.missing),
    ]);
    return h('div', { class: 'plate mp-bundle' },
      h('span', { class: 'label' }, T.bundle),
      b.complete == null ? h('span', { class: 'muted' }, T.bundleUnknown) : parts,
      b.family ? h('span', { class: 'faint', style: 'font-size:13px' }, T.bundleChecked) : null);
  }

  async makeSample() {
    try { await route.render(this.mid); toast(T.sampleQueued); } catch (e) { toast(missingRoute(e) ? T.sampleOff : e.message, true); }
  }

  // ---- samples ----
  samplesPlate() {
    const tiles = [];
    if (this.model.preview) tiles.push({ key: 'p:' + this.mid, path: '/api/v1/media/models/preview?id=' + encodeURIComponent(this.mid), kind: 'image', nsfw: this.model.nsfw, cap: T.preview });
    for (const s of this.samples || []) {
      tiles.push({ key: 's:' + s.hash, path: '/api/v1/media/sample/' + s.hash, kind: s.kind || 'image', nsfw: !!s.nsfw, cap: s.origin === 'own' ? T.madeHere : (s.origin || ''), prompt: s.prompt });
    }
    const blur = this.state.blur;
    const figs = tiles.map((t) => {
      const mature = t.nsfw && (blur === 'always' || (blur === 'ask' && !this.state.reveal));
      const art = h('div', { class: 'mp-art' + (mature ? ' blurred' : ''), 'data-key': t.key, 'data-path': t.path, 'data-kind': t.kind });
      return h('figure', { class: 'mp-tile', title: t.prompt || '' },
        art,
        mature && blur === 'ask' ? h('button', { type: 'button', class: 'mp-show', onclick: () => this.setState({ reveal: true }) }, T.show) : null,
        mature ? h('span', { class: 'sr' }, T.matureTile) : null,
        h('figcaption', { class: 'mono' }, t.cap));
    });
    return h('div', { class: 'mp-samples' },
      h('div', { class: 'label', style: 'margin-bottom:10px' }, T.samples),
      figs.length ? h('div', { class: 'mp-tiles' }, figs) : h('div', { class: 'note' }, T.noSamples),
      h('p', { class: 'faint', style: 'font-size:13px;margin:10px 0 0' }, T.samplesLead));
  }

  watchSamples() {
    this.io?.disconnect();
    this.io = new IntersectionObserver((entries) => {
      for (const e of entries) {
        if (!e.isIntersecting) continue;
        this.io.unobserve(e.target);
        const el = e.target;
        blobOf(el.dataset.key, el.dataset.path).then((url) => {
          if (!url || !el.isConnected) return;
          const k = el.dataset.kind;
          if (k === 'video') el.replaceChildren(h('video', { src: url, controls: true, preload: 'metadata', playsinline: true, muted: true }));
          else if (k === 'audio') el.replaceChildren(h('audio', { src: url, controls: true }));
          else el.replaceChildren(h('img', { src: url, alt: '', loading: 'lazy' }));
        });
      }
    }, { rootMargin: '200px' });
    this.querySelectorAll('.mp-art[data-key]').forEach((el) => this.io.observe(el));
  }

  // ---- variants ----
  rows() {
    const all = (this.variants?.variants || []).filter((v) => v.relation !== 'adapter');
    const { kind, sort } = this.state;
    const shown = all.filter((v) => kind === 'all' || v.relation === kind || (kind === 'finetune' && v.relation === 'merge'));
    const order = { official: 0, quantized: 1, finetune: 2, merge: 2 };
    const sorters = {
      pick: (a, b) => (a.rank != null && b.rank != null ? a.rank - b.rank : (order[a.relation] ?? 3) - (order[b.relation] ?? 3) || (b.downloads || 0) - (a.downloads || 0)),
      downloads: (a, b) => (b.downloads || 0) - (a.downloads || 0),
      likes: (a, b) => (b.likes || 0) - (a.likes || 0),
      newest: (a, b) => days(b.updated_at) - days(a.updated_at),
    };
    return { all, shown: shown.slice().sort(sorters[sort]) };
  }

  runnable(v) {
    return (v.requires || []).every((r) => this.runs.includes(r));
  }

  installedVariant(v) {
    return (store.models || []).some((m) => m.repo && v.id === 'hf:' + m.repo);
  }

  variantsSection() {
    const head = h('div', { class: 'mp-head' },
      h('div', null, h('h2', null, T.variantsTitle), h('p', { class: 'muted', style: 'max-width:70ch;margin:6px 0 0' }, T.variantsLead)));
    if (this.variantsState === 'loading') return h('section', { class: 'stack' }, head, h('div', { class: 'empty' }, T.variantsLoading));
    if (this.variantsState.startsWith('error:')) return h('section', { class: 'stack' }, head, h('div', { class: 'note bad' }, `${T.variantsFailed} ${this.variantsState.slice(6)}`));
    const { all, shown } = this.rows();
    if (!all.length) return h('section', { class: 'stack' }, head, h('div', { class: 'note' }, T.variantsNone));
    const kinds = ['all', ...['official', 'quantized', 'finetune'].filter((k) => all.some((v) => v.relation === k || (k === 'finetune' && v.relation === 'merge')))];
    const count = (k) => (k === 'all' ? all.length : all.filter((v) => v.relation === k || (k === 'finetune' && v.relation === 'merge')).length);
    const controls = h('div', { class: 'row', style: 'gap:8px 20px' },
      h('div', { class: 'seg', role: 'group', 'aria-label': T.kindLabel },
        kinds.map((k) => h('button', { type: 'button', class: this.state.kind === k ? 'on' : '', 'aria-pressed': this.state.kind === k ? 'true' : 'false', onclick: () => this.setState({ kind: k }) }, `${T.kinds[k]} ${count(k)}`))),
      h('div', { class: 'seg', role: 'group', 'aria-label': T.sortLabel },
        Object.entries(T.sorts).map(([k, name]) => h('button', { type: 'button', class: this.state.sort === k ? 'on' : '', 'aria-pressed': this.state.sort === k ? 'true' : 'false', onclick: () => this.setState({ sort: k }) }, name))));
    head.append(controls);

    const visible = shown.filter((v) => this.state.showHidden || this.runnable(v));
    const hiddenList = shown.filter((v) => !this.runnable(v));
    const hasRank = visible.some((v) => v.rank != null);
    const pickV = this.variants.pick ? all.find((v) => v.id === this.variants.pick.id) : null;
    const banner = pickV
      ? h('div', { class: 'plate mp-pick' },
        h('span', { class: 'chip warn' }, T.pick), h('strong', null, T.pickBy(pickV.name, pickV.maker)),
        h('span', { class: 'muted' }, this.variants.pick.why || ''))
      : null;

    const cols = hasRank ? 'mp-cols rank' : 'mp-cols';
    const header = h('div', { class: 'mp-row mp-hd label ' + cols },
      hasRank ? h('div', null, T.cols.rank) : null,
      ['variant', 'kind', 'format', 'size', 'downloads', 'likes', 'age', 'specialty'].map((k) => h('div', null, T.cols[k])), h('div'));
    const rowEls = visible.map((v) => this.row(v, hasRank, cols, pickV && pickV.id === v.id));
    const table = h('div', { class: 'mp-scroll' }, h('div', { class: 'mp-table', role: 'table' }, header, rowEls));

    const need = {};
    for (const v of hiddenList) for (const r of (v.requires || []).filter((x) => !this.runs.includes(x))) need[requirement(r)] = (need[requirement(r)] || 0) + 1;
    const hiddenNote = hiddenList.length
      ? h('div', { class: 'mp-hidden' },
        h('strong', null, T.hidden(hiddenList.length)), ' ',
        Object.entries(need).map(([r, n]) => T.needCount(n, T.needs[r])).join(', '), '. ',
        h('button', { type: 'button', onclick: () => this.setState({ showHidden: !this.state.showHidden }) }, this.state.showHidden ? T.hideHidden : T.showHidden))
      : null;

    return h('section', { class: 'stack' }, head,
      this.variantsState === 'fixture' ? h('div', { class: 'note warn' }, T.variantsOff) : null,
      banner, table, hiddenNote);
  }

  row(v, hasRank, cols, isPick) {
    const inCompare = this.state.compare.includes(v.id);
    const specs = specialties(v, this.profiles);
    const installed = this.installedVariant(v);
    const taste = (this.profiles.get(v.id)?.matches_taste) || null;
    return h('div', { class: 'mp-row ' + cols + (isPick ? ' top' : ''), role: 'row' },
      hasRank ? h('div', { class: 'mono brass' }, v.rank != null ? 'No. ' + v.rank : '') : null,
      h('div', { style: 'min-width:0' },
        h('a', { href: v.url, ...EXTERNAL, class: 'mp-name' }, v.name),
        h('div', { class: 'muted mono mp-sub' }, v.maker),
        taste ? h('div', { style: 'margin-top:6px' }, h('span', { class: 'chip warn' }, T.taste(taste))) : null),
      h('div', null, h('span', { class: 'chip quiet' }, T.relLabel[v.relation] || v.relation)),
      h('div', { class: 'mono mp-small' }, formatLabel(v)),
      h('div', { class: 'mono' }, sizeRange(v)),
      h('div', { class: 'mono' }, fmtN(v.downloads)),
      h('div', { class: 'mono' }, fmtN(v.likes)),
      h('div', { class: 'mono muted' }, ageOf(v.updated_at)),
      h('div', { class: 'row', style: 'gap:6px' }, specs.map((s) => h('span', { class: 'chip warn' }, s))),
      h('div', { class: 'row mp-actions' },
        h('button', { type: 'button', class: inCompare ? 'on' : '', 'aria-pressed': inCompare ? 'true' : 'false', title: !inCompare && this.state.compare.length >= MAX_COMPARE ? T.compareFull : '', onclick: () => this.toggleCompare(v.id) }, inCompare ? T.comparing : T.compare),
        installed
          ? h('span', { class: 'chip ok' }, T.installed)
          : h('a', { class: 'btn', href: v.url, title: T.getHint, ...EXTERNAL }, T.get)));
  }

  toggleCompare(id) {
    const c = this.state.compare;
    if (c.includes(id)) return this.setState({ compare: c.filter((x) => x !== id) });
    if (c.length >= MAX_COMPARE) return toast(T.compareFull, true);
    this.setState({ compare: [...c, id] });
  }

  // ---- compare ----
  compareSection() {
    const head = h('div', { class: 'mp-head' },
      h('div', null, h('h2', null, T.compareTitle), h('p', { class: 'muted', style: 'max-width:70ch;margin:6px 0 0' }, T.compareLead)),
      h('button', { type: 'button', class: this.state.diff ? 'on' : '', 'aria-pressed': this.state.diff ? 'true' : 'false', onclick: () => this.setState({ diff: !this.state.diff }) }, T.diffOnly));
    const byId = new Map((this.variants?.variants || []).map((v) => [v.id, v]));
    const picked = this.state.compare.map((id) => byId.get(id)).filter(Boolean);
    if (!picked.length) return h('section', { class: 'stack' }, head, h('div', { class: 'note' }, T.compareEmpty));

    const sel = picked.map((v) => {
      const tiers = tiersOf(v).reverse();
      const i = Math.min(this.state.tiers[v.id] || 0, Math.max(0, tiers.length - 1));
      return { v, tiers, tier: tiers[i] || null, p: this.profiles.get(v.id) };
    });
    const cell = (v, extra) => ({ v, mark: null, tip: '', n: null, ...(extra || {}) });
    const defs = [
      ['kind', ({ v }) => cell(T.relLabel[v.relation] || v.relation)],
      ['format', ({ v, tier }) => cell(tier ? tier.name : (v.formats || []).join(' / ') || T.missingValue)],
      ['size', ({ tier }) => (tier ? cell(gb(tier.size_bytes), { n: -tier.size_bytes, mark: T.marks.est, tip: T.tipEstSize }) : cell(T.missingValue))],
      ['memory', ({ tier }) => (tier ? cell(gb(tier.size_bytes + 1.6e9), { n: -(tier.size_bytes + 1.6e9), mark: T.marks.est, tip: T.tipEstMemory }) : cell(T.missingValue))],
      ['quality', ({ p }) => {
        const q = qualityOf(p);
        if (!q || !q.text || (q.source === 'inferred' && !q.quote)) return cell(T.missingValue);
        return cell(q.text, { source: q.source, quote: q.quote });
      }],
      ['specialty', ({ v }) => cell(specialties(v, this.profiles).join(', ') || T.missingValue)],
      ['downloads', ({ v }) => cell(fmtN(v.downloads), { n: v.downloads })],
      ['likes', ({ v }) => cell(fmtN(v.likes), { n: v.likes })],
      ['age', ({ v }) => cell(ageOf(v.updated_at), { n: v.updated_at ? -(Date.now() - Date.parse(v.updated_at)) : null })],
      ['license', ({ v }) => cell(v.license || T.missingValue)],
    ];
    let rows = defs.map(([key, fn]) => {
      const cs = sel.map(fn);
      const ns = cs.map((x) => x.n).filter((n) => n != null);
      const mx = ns.length ? Math.max(...ns) : null;
      cs.forEach((x) => { x.best = mx != null && x.n === mx && ns.some((n) => n !== mx); });
      return { key, cs, same: cs.every((x) => x.v === cs[0].v) };
    });
    if (this.state.diff && sel.length > 1) rows = rows.filter((r) => !r.same);

    const grid = `grid-template-columns:170px repeat(${sel.length}, minmax(180px, 1fr))`;
    const headRow = h('div', { class: 'mp-cmp-row', style: grid },
      h('div'),
      sel.map(({ v, tiers, tier }) => h('div', { class: 'mp-cmp-head' },
        h('div', { class: 'mp-cmp-title' }, v.name),
        h('div', { class: 'muted mono mp-sub' }, `${v.maker}  -  ${T.relLabel[v.relation] || v.relation}`),
        tiers.length > 1
          ? h('div', { class: 'row', style: 'gap:6px', role: 'group', 'aria-label': 'Quant' }, tiers.map((t, i) => h('button', { type: 'button', class: t === tier ? 'on' : '', 'aria-pressed': t === tier ? 'true' : 'false', onclick: () => this.setState({ tiers: { ...this.state.tiers, [v.id]: i } }) }, t.name)))
          : null,
        h('button', { type: 'button', class: 'linkish', onclick: () => this.toggleCompare(v.id) }, T.remove))));
    const bodyRows = rows.map((r) => h('div', { class: 'mp-cmp-row', style: grid },
      h('div', { class: 'label mp-cmp-label' }, T.rows[r.key]),
      r.cs.map((c) => h('div', { class: 'mp-cmp-cell' + (c.best ? ' best' : ''), title: c.tip },
        h('span', null, c.v),
        c.mark ? h('span', { class: 'mp-mark', tabindex: c.tip ? '0' : null, title: c.tip }, c.mark) : markOf(c.source, c.quote),
        c.best ? h('span', { class: 'mp-best' }, T.best) : null))));
    return h('section', { class: 'stack' }, head,
      h('div', { class: 'plate mp-scroll', style: 'padding:0' }, h('div', { style: `min-width:${170 + sel.length * 190}px` }, headRow, bodyRows)),
      h('p', { class: 'faint', style: 'font-size:13px;margin:0' }, T.compareNote));
  }

  // ---- LoRAs ----
  setApplied(id, on) {
    const set = new Set(this.state.applied);
    if (on) set.add(id); else set.delete(id);
    this.state.applied = [...set];
    save('cab.media.loras.' + this.mid, JSON.stringify(this.state.applied));
    this.draw();
  }

  lorasSection() {
    const fits = this.bundle?.loras || [];
    const byId = new Map((store.models || []).map((m) => [m.id, m]));
    const cards = fits.map((l) => {
      const m = byId.get(l.id) || {};
      const on = this.state.applied.includes(l.id);
      const verdict = l.verdict?.state || 'fits';
      return h('article', { class: 'plate mp-lora' },
        h('div', { class: 'row', style: 'justify-content:space-between;gap:10px;align-items:baseline' },
          h('div', { class: 'mp-lora-name' }, l.name),
          h('span', { class: 'chip ' + (verdict === 'fits' ? 'ok' : 'warn'), title: l.verdict?.reason || '' }, verdict === 'fits' ? T.fits : T.unverified)),
        h('div', { class: 'muted mono mp-sub' }, [m.author, m.base].filter(Boolean).join('  -  ')),
        (m.trained_words || []).length ? h('div', null, h('div', { class: 'label', style: 'margin-bottom:4px' }, T.trigger), h('div', { class: 'row', style: 'gap:6px' }, m.trained_words.slice(0, 8).map((w) => h('span', { class: 'chip quiet' }, w)))) : null,
        h('div', { class: 'mono muted mp-sub' }, `${bytes(m.size || 0)}${m.modified ? '  -  ' + T.updated(ageOf(new Date(m.modified * 1000).toISOString())) : ''}`),
        h('button', { type: 'button', class: on ? 'primary' : '', 'aria-pressed': on ? 'true' : 'false', onclick: () => this.setApplied(l.id, !on) }, on ? T.applied : T.apply));
    });
    const avail = (this.variants?.variants || []).filter((v) => v.relation === 'adapter');
    const availCards = avail.slice(0, 24).map((v) => h('article', { class: 'plate mp-lora' },
      h('div', { class: 'mp-lora-name' }, v.name),
      h('div', { class: 'muted mono mp-sub' }, v.maker),
      h('div', { class: 'mono muted mp-sub' }, `${fmtN(v.downloads)} ${T.downloadsWord}  -  ${fmtN(v.likes)} ${T.likesWord}  -  ${T.updated(ageOf(v.updated_at))}`),
      h('a', { class: 'btn', href: v.url, title: T.getHint, ...EXTERNAL }, T.get)));
    return h('section', { class: 'stack' },
      h('div', { class: 'mp-head' },
        h('div', null, h('h2', null, T.lorasTitle), h('p', { class: 'muted', style: 'max-width:70ch;margin:6px 0 0' }, T.lorasLead)),
        h('span', { class: 'chip warn' }, T.appliedCount(this.state.applied.filter((id) => fits.some((l) => l.id === id)).length))),
      cards.length ? h('div', { class: 'grid mp-loras' }, cards) : h('div', { class: 'note' }, T.loraNone),
      this.bundle?.hidden_loras ? h('p', { class: 'faint', style: 'margin:0' }, T.loraHidden(this.bundle.hidden_loras)) : null,
      availCards.length ? [h('h3', null, T.availableLoras), h('div', { class: 'grid mp-loras' }, availCards)] : null);
  }

  // ---- blur setting ----
  blurSection() {
    return h('section', { class: 'plate mp-blur' },
      h('div', { style: 'flex:1 1 320px' }, h('strong', null, T.blurTitle), h('div', { class: 'muted', style: 'font-size:14px' }, T.blurLead)),
      h('div', { class: 'seg', role: 'group', 'aria-label': T.blurLabel },
        Object.entries(T.blurModes).map(([k, name]) => h('button', { type: 'button', class: this.state.blur === k ? 'on' : '', 'aria-pressed': this.state.blur === k ? 'true' : 'false', onclick: () => { save('cab.media.blur', k); this.setState({ blur: k, reveal: false }); } }, name))));
  }
}
customElements.define('cab-model', CabModel);
