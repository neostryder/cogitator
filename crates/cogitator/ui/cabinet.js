// The Engine Cabinet shell: the key gate, the header, the theme and effects switches, the poller and the router.
// Components use the light DOM and build elements with h(), so nothing from the network is ever parsed as HTML.

import { FIXTURE_TASKS, FIXTURE_TRENDING, FIXTURE_SEARCH, FIXTURE_PICKS, FIXTURE_SIZES, FIXTURE_GATE, FIXTURE_PRESSURE_HOSTS } from '/ui/fixtures.js';

export function h(tag, attrs, ...kids) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v == null || v === false) continue;
    if (k === 'class') el.className = v;
    else if (k.startsWith('on') && typeof v === 'function') el.addEventListener(k.slice(2), v);
    else if (k === 'text') el.textContent = v;
    else el.setAttribute(k, v === true ? '' : v);
  }
  for (const kid of kids.flat(Infinity)) {
    if (kid == null || kid === false) continue;
    el.append(kid.nodeType ? kid : document.createTextNode(String(kid)));
  }
  return el;
}

export function icon(markup, label) {
  const span = document.createElement('span');
  span.innerHTML = markup; // constants in this file only
  const svg = span.firstElementChild;
  svg.setAttribute('aria-hidden', 'true');
  if (label) svg.setAttribute('focusable', 'false');
  return svg;
}

const ICONS = {
  system: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8M12 16v4"/></svg>',
  light: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4"/></svg>',
  dark: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M20 14.5A8.5 8.5 0 0 1 9.5 4 8.5 8.5 0 1 0 20 14.5z"/></svg>',
  fxOn: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3l1.8 5.2L19 10l-5.2 1.8L12 17l-1.8-5.2L5 10l5.2-1.8z"/><path d="M19 17l.7 2 2 .7-2 .7-.7 2-.7-2-2-.7 2-.7z"/></svg>',
  fxOff: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3l1.8 5.2L19 10l-5.2 1.8L12 17l-1.8-5.2L5 10l5.2-1.8z" opacity=".45"/><path d="M4 4l16 16"/></svg>',
  fxAuto: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3l1.8 5.2L19 10l-5.2 1.8L12 17l-1.8-5.2L5 10l5.2-1.8z"/><circle cx="19" cy="19" r="2.2"/></svg>',
  fleet: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"><rect x="3.5" y="3.5" width="7" height="7" rx="1.5"/><rect x="13.5" y="3.5" width="7" height="7" rx="1.5"/><rect x="3.5" y="13.5" width="7" height="7" rx="1.5"/><rect x="13.5" y="13.5" width="7" height="7" rx="1.5"/></svg>',
  models: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"><path d="M12 3l8 4.5v9L12 21l-8-4.5v-9z"/><path d="M4 7.5l8 4.5 8-4.5M12 12v9"/></svg>',
  discover: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="10.5" cy="10.5" r="6.5"/><path d="M15.5 15.5L21 21M8 10.5h5M10.5 8v5"/></svg>',
  media: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="16" rx="2"/><circle cx="9" cy="10" r="1.8"/><path d="M21 16l-5-5-8 9"/></svg>',
  roles: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="5.5" cy="6" r="2.2"/><circle cx="18.5" cy="12" r="2.2"/><circle cx="5.5" cy="18" r="2.2"/><path d="M7.7 6h4.8a3 3 0 0 1 3 3v.8M7.7 18h4.8a3 3 0 0 0 3-3v-.8"/></svg>',
  sharing: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="6" cy="12" r="2.6"/><circle cx="17.5" cy="6" r="2.6"/><circle cx="17.5" cy="18" r="2.6"/><path d="M8.3 10.8l6.9-3.6M8.3 13.2l6.9 3.6"/></svg>',
  activity: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 12h4l2.5-7 5 14 2.5-7h4"/></svg>',
  logo: '<svg viewBox="0 0 64 64" fill="none" stroke="currentColor"><circle cx="32" cy="32" r="21.5" stroke-width="6" stroke-dasharray="5.63 5.63"/><circle cx="32" cy="32" r="18" stroke-width="2.4"/><path d="M19 32Q32 22 45 32Q32 42 19 32Z" stroke-width="2.4" stroke-linejoin="round"/><circle cx="32" cy="32" r="4.6" fill="currentColor" stroke="none"/></svg>',
};
export { ICONS };

// ---- formatting ----
export function mb(n) {
  if (n == null) return '-';
  return n >= 1000 ? (n / 1000).toFixed(n >= 10000 ? 0 : 1) + ' GB' : Math.round(n) + ' MB';
}
export function bytes(n) {
  if (n == null) return '-';
  return n >= 1e9 ? (n / 1e9).toFixed(2) + ' GB' : (n / 1e6).toFixed(0) + ' MB';
}
export function dur(s) {
  if (s == null) return '-';
  if (s < 90) return s + 's';
  if (s < 5400) return Math.round(s / 60) + 'm ' + String(Math.round(s % 60)).padStart(2, '0') + 's';
  return (s / 3600).toFixed(1) + 'h';
}
export function short(hash) {
  return hash ? hash.slice(0, 12) : '-';
}

// ---- the key ----
const KEY = 'cab.key';
let key = null;
// Set when Cloudflare Access has already signed this visitor in: the gateway then needs no key from the browser.
let access = null;
try { key = sessionStorage.getItem(KEY) || localStorage.getItem(KEY); } catch (e) { /* storage blocked: the gate asks each visit */ }

export class ApiError extends Error {
  constructor(message, status, code) { super(message); this.status = status; this.code = code; }
}

/** The request header that proves who is asking: nothing when Access vouches for the visitor, else the key. */
function auth() {
  return access ? {} : { authorization: 'Bearer ' + key };
}

/** Whether a person is signed in by key or by Cloudflare Access. */
function signedIn() {
  return Boolean(access || key);
}

export function setKey(value, remember) {
  key = value;
  try {
    sessionStorage.removeItem(KEY); localStorage.removeItem(KEY);
    if (value) (remember ? localStorage : sessionStorage).setItem(KEY, value);
  } catch (e) { /* storage blocked */ }
}

export async function api(path, opts = {}) {
  const r = await fetch(path, {
    method: opts.method || 'GET',
    headers: { ...auth(), ...(opts.body ? { 'content-type': 'application/json' } : {}) },
    body: opts.body ? JSON.stringify(opts.body) : undefined,
    signal: opts.signal,
  });
  const data = await r.json().catch(() => null);
  if (path === '/api/v1/hosts') store.offline = r.headers.has('x-cogitator-offline');
  if (path === '/api/v1/gate') store.gateOffline = r.headers.has('x-cogitator-offline');
  if (r.status === 401 || r.status === 403) {
    const e = new ApiError(data?.error?.message || 'the key was refused', r.status, data?.error?.code);
    if (opts.quietAuth !== true) signOut(r.status === 403 ? 'That key can read but not manage. Use a manage key.' : 'That key was refused.');
    throw e;
  }
  if (!r.ok) throw new ApiError(data?.error?.message || r.statusText, r.status, data?.error?.code);
  return data;
}

// A picture the gateway serves behind the key, as an object URL an <img> can show (an <img> cannot send the key itself).
export async function apiBlob(path) {
  const r = await fetch(path, { headers: auth() });
  if (!r.ok) throw new ApiError(r.statusText, r.status);
  return URL.createObjectURL(await r.blob());
}

export function mediaFixture() {
  return new URLSearchParams(location.search).get('fixture') === '1' || new URLSearchParams(location.hash.split('?')[1] || '').get('fixture') === '1';
}

async function mediaRoute(path, fixture, unavailable, opts = {}) {
  if (mediaFixture()) return { ...fixture, fixture: true };
  try { return await api('/api/v1/media/' + path, opts); } catch (e) {
    if (e.status === 404) return { ...fixture, fixture: true };
    return unavailable;
  }
}

export const mediaTasks = () => mediaRoute('tasks', FIXTURE_TASKS, null);
export const mediaPicks = () => mediaRoute('picks', FIXTURE_PICKS, null);
export const mediaSizes = (ids) => mediaRoute('sizes?' + new URLSearchParams({ ids: ids.join(',') }), FIXTURE_SIZES, null, { quietAuth: true });
export const mediaSimilar = (query, items) => mediaFixture() ? Promise.resolve({ available: false, scores: {} }) : api('/api/v1/media/similar', { method: 'POST', body: { query, items }, quietAuth: true }).catch(() => ({ available: false, scores: {} }));
export function mediaTrending(task, window = 'now', limit = 12) {
  const unavailable = { task, window, items: [], fetched_at: null, sources: { huggingface: 'error', civitai: task === 'make-picture' ? 'error' : 'off' } };
  const fixture = FIXTURE_TRENDING[task]?.[window] || unavailable;
  const query = new URLSearchParams({ task, window, limit: String(Math.max(1, Math.min(50, limit))) });
  return mediaRoute('trending?' + query, fixture, unavailable);
}
export function mediaSearch(task, query = '', options = {}) {
  const unavailable = { task, window: 'all', items: [], next_cursor: null, hidden: { floors: 0 }, fetched_at: null, sources: { huggingface: 'error', civitai: task === 'make-picture' ? 'error' : 'off' } };
  const fixture = FIXTURE_SEARCH[task]?.(query, options) || unavailable;
  const params = new URLSearchParams({ task, q: query, limit: String(Math.max(1, Math.min(50, options.limit || 50))), sort: options.sort || 'best', floors: options.floors === false ? '0' : '1', fold: options.fold === false ? '0' : '1' });
  if (options.cursor) params.set('cursor', options.cursor);
  return mediaRoute('search?' + params, fixture, unavailable, { signal: options.signal });
}

// ---- live data ----
// One long request carries every change as it happens. If it cannot be held, a plain poll keeps the page honest until it can.
export const store = { hosts: null, installs: [], catalog: [], activity: null, gate: null, gateFailing: false, gateOffline: false, leases: null, skew: 0, failing: false, offline: false, live: false };
const bus = new EventTarget();
export const onData = (fn) => { bus.addEventListener('data', fn); return () => bus.removeEventListener('data', fn); };
let timer = null;
let stream = null;
let hiddenTimer = null;

function apply(hosts, installs, catalog, activity) {
  store.hosts = hosts; store.installs = installs?.requests || []; store.catalog = catalog?.models || [];
  if (activity) {
    store.activity = activity;
    // How far this device's clock sits from the machine's, so "12 s ago" is right even when they disagree.
    store.skew = Date.now() - activity.server_now_ms;
  }
  store.failing = false;
  bus.dispatchEvent(new Event('data'));
}

async function refreshGate() {
  try {
    store.gate = mediaFixture() ? FIXTURE_GATE : await api('/api/v1/gate');
    store.gateFailing = false;
  } catch (e) {
    store.gate = null;
    store.gateFailing = true;
    store.gateOffline = false;
  }
}

// Memory other programs have requested from this machine. An older gateway has no such page, so the panel stays hidden.
async function refreshLeases() {
  try {
    store.leases = mediaFixture() ? null : await api('/api/v1/lease');
  } catch (e) {
    store.leases = null;
  }
}

export async function refresh() {
  if (mediaFixture()) {
    await refreshGate();
    store.offline = false;
    store.gateOffline = false;
    apply(FIXTURE_PRESSURE_HOSTS, null, null, null);
    return;
  }
  try {
    const [hosts, installs, catalog, activity] = await Promise.all([
      api('/api/v1/hosts'), api('/v1/cogitator/installs'), api('/v1/cogitator/catalog'), api('/api/v1/activity'), refreshGate(), refreshLeases(),
    ]);
    apply(hosts, installs, catalog, activity);
    return;
  } catch (e) {
    if (e instanceof ApiError && (e.status === 401 || e.status === 403)) return;
    store.failing = true;
  }
  bus.dispatchEvent(new Event('data'));
}

async function hold(signal) {
  const r = await fetch('/api/v1/stream', { headers: auth(), signal });
  if (r.status === 401 || r.status === 403) {
    signOut(r.status === 403 ? 'That key can read but not manage. Use a manage key.' : 'That key was refused.');
    return false;
  }
  if (!r.ok || !r.body) throw new Error('no stream');
  const reader = r.body.getReader();
  const text = new TextDecoder();
  let pending = '';
  store.live = true;
  for (;;) {
    const { value, done } = await reader.read();
    if (done) break;
    pending += text.decode(value, { stream: true });
    let end;
    while ((end = pending.indexOf('\n\n')) >= 0) {
      const frame = pending.slice(0, end);
      pending = pending.slice(end + 2);
      if (!frame.startsWith('data: ')) continue;
      try {
        const doc = JSON.parse(frame.slice(6));
        store.offline = false;
        await Promise.all([refreshGate(), refreshLeases()]);
        apply(doc.hosts, doc.installs, doc.catalog, doc.activity);
      } catch (e) { /* a torn frame is dropped; the next snapshot replaces it */ }
    }
  }
  return true;
}

async function keepLive() {
  const mine = new AbortController();
  stream = mine;
  while (!mine.signal.aborted) {
    try {
      if (await hold(mine.signal) === false) return;
    } catch (e) {
      if (mine.signal.aborted) return;
    }
    store.live = false;
    // The stream dropped: read once the old way so the page shows the truth, then try the stream again.
    await refresh();
    await new Promise((resolve) => setTimeout(resolve, 3000));
  }
}

function startPolling() {
  stopPolling();
  refresh();
  if (!mediaFixture()) keepLive();
}
function stopPolling() {
  stream?.abort(); stream = null; store.live = false;
  if (timer) clearInterval(timer);
  timer = null;
}
// A tab nobody is looking at gives up its connection after a minute and takes it back when it is shown again.
document.addEventListener('visibilitychange', () => {
  if (!signedIn()) return;
  clearTimeout(hiddenTimer);
  if (document.hidden) hiddenTimer = setTimeout(() => { stream?.abort(); stream = null; store.live = false; }, 60000);
  else if (!stream) startPolling();
});

let appEl = null;
export function signOut(message) {
  access = null;
  setKey(null, false);
  stopPolling();
  store.hosts = null;
  store.gate = null;
  store.gateFailing = false;
  store.gateOffline = false;
  appEl?.showGate(message);
}

export function pendingInstalls() { return store.installs.filter((r) => r.status === 'pending'); }
export function hostList() {
  const h0 = store.hosts;
  if (!h0) return [];
  const me = { name: h0.self.name, self: true, up: true, ledger: h0.self.ledger, vram: h0.self.vram, roles: h0.self.roles || [] };
  const peers = (h0.peers || []).map((p) => ({ name: p.name, self: false, up: p.up, url: p.url, error: p.error, ledger: p.ledger, models: p.models || [] }));
  return [me, ...peers];
}

let toastTimer = null;
export function toast(message, bad) {
  document.querySelector('.toast')?.remove();
  const t = h('div', { class: 'toast' + (bad ? ' bad' : ''), role: 'status' }, message);
  document.body.append(t);
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => t.remove(), bad ? 7000 : 3500);
}

// ---- theme and effects ----
const THEMES = ['system', 'light', 'dark'];
const FX = ['auto', 'on', 'off'];
function saved(name, allowed, fallback) {
  try { const v = localStorage.getItem(name); return allowed.includes(v) ? v : fallback; } catch (e) { return fallback; }
}
function save(name, value) { try { localStorage.setItem(name, value); } catch (e) { /* storage blocked */ } }
const reduce = matchMedia('(prefers-reduced-motion: reduce)');
let theme = saved('cab.theme', THEMES, 'system');
let fx = saved('cab.fx', FX, 'auto');
function applyLook() {
  const root = document.documentElement;
  if (theme === 'system') delete root.dataset.theme; else root.dataset.theme = theme;
  root.dataset.fx = fx === 'auto' ? (reduce.matches ? 'off' : 'on') : fx;
}
reduce.addEventListener('change', applyLook);
applyLook();

// ---- the shell ----
const ROUTES = [['#/', 'Fleet', 'fleet'], ['#/models', 'Models', 'models'], ['#/discover', 'Discover', 'discover'], ['#/media', 'Media', 'media'], ['#/roles', 'Roles', 'roles'], ['#/sharing', 'Sharing', 'sharing'], ['#/activity', 'Activity', 'activity']];

class CabApp extends HTMLElement {
  connectedCallback() {
    appEl = this;
    window.addEventListener('hashchange', () => this.route());
    onData(() => this.updateBar());
    this.open();
  }

  /** Asks the gateway who Cloudflare Access says is here; only a visitor it cannot vouch for sees the key box. */
  async open() {
    if (mediaFixture()) { this.showApp(); return; }
    let me = null;
    let why = '';
    // A single failed or slow answer must not send a signed-in manager to the key box, so it is asked up to three times.
    for (let attempt = 0; attempt < 3 && !me; attempt++) {
      if (attempt) await new Promise((r) => setTimeout(r, 400 * attempt));
      try {
        const res = await fetch('/api/v1/whoami', { cache: 'no-store' });
        if (res.ok) me = await res.json();
        else why = 'the gateway answered ' + res.status;
      } catch (e) { why = 'the gateway did not answer'; }
    }
    if (me && me.signed_in && me.manage) access = { email: me.email };
    else if (me && me.signed_in && !key) { this.showGate('Signed in as ' + me.email + ', which may not manage this machine. Enter a manage key instead.'); return; }
    else if (!me && !key) { this.showGate('Could not ask who is signed in (' + why + '). Reload to try again, or enter a manage key.'); return; }
    if (signedIn()) this.showApp(); else this.showGate();
  }

  showGate(message) {
    stopPolling();
    const input = h('input', { type: 'password', autocomplete: 'off', placeholder: 'cog-...', 'aria-label': 'Manage key', required: true });
    const remember = h('input', { type: 'checkbox', id: 'remember', style: 'width:auto;min-height:0' });
    const err = h('div', { class: 'note bad', hidden: !message }, message || '');
    err.hidden = !message;
    const form = h('form', { class: 'plate gate stack', onsubmit: async (e) => {
      e.preventDefault();
      err.hidden = true;
      setKey(input.value.trim(), remember.checked);
      try {
        await api('/api/v1/hosts', { quietAuth: true });
        this.showApp();
      } catch (ex) {
        setKey(null, false);
        err.textContent = ex.status === 403 ? 'That key can run models but not manage the cabinet. Use a manage key.' : ex.status === 401 ? 'That key was not accepted.' : 'Cannot reach the gateway: ' + ex.message;
        err.hidden = false;
      }
    } },
      h('div', { class: 'brand' }, icon(ICONS.logo), 'Cogitator'),
      h('p', { class: 'muted' }, 'This cabinet manages the models on this machine and its fleet. Enter a manage key to open it.'),
      err,
      h('label', { class: 'field' }, h('span', { class: 'label' }, 'Manage key'), input),
      h('label', { class: 'row', for: 'remember' }, remember, h('span', { class: 'muted' }, 'Remember it on this device (otherwise it is forgotten when the tab closes)')),
      h('button', { class: 'primary', type: 'submit' }, 'Open the cabinet'),
      h('p', { class: 'faint' }, 'Create one on this machine with: cogitator keys new <name> --scope manage'),
    );
    this.replaceChildren(h('div', { class: 'frame' }, form));
    input.focus();
  }

  showApp() {
    this.tabs = h('nav', { class: 'tabs', 'aria-label': 'Sections' }, ROUTES.map(([href, name, glyph]) => h('a', { href }, icon(ICONS[glyph]), h('span', { class: 'tab-label' }, name))));
    this.need = h('span');
    this.themeBtn = h('button', { class: 'icon', type: 'button', onclick: () => { theme = THEMES[(THEMES.indexOf(theme) + 1) % 3]; save('cab.theme', theme); applyLook(); this.updateSwitches(); } });
    this.fxBtn = h('button', { class: 'icon', type: 'button', onclick: () => { fx = FX[(FX.indexOf(fx) + 1) % 3]; save('cab.fx', fx); applyLook(); this.updateSwitches(); } });
    this.main = h('main', { id: 'main' });
    this.status = h('span', { class: 'chip bad', hidden: true }, 'gateway unreachable');
    const bar = h('header', { class: 'bar' },
      h('a', { class: 'brand', href: '#/' }, icon(ICONS.logo), 'Cogitator'),
      this.tabs,
      h('div', { class: 'bar-end' }, this.status, this.need, this.fxBtn, this.themeBtn,
        access ? h('span', { class: 'chip quiet', title: 'Signed in through Cloudflare Access' }, access.email)
          : h('button', { type: 'button', onclick: () => signOut() }, 'Lock')),
    );
    this.replaceChildren(h('div', { class: 'frame' }, bar, this.main));
    this.updateSwitches();
    this.route();
    startPolling();
  }

  updateSwitches() {
    const tl = { system: 'Theme: follows the system. Click for light.', light: 'Theme: light. Click for dark.', dark: 'Theme: dark. Click for system.' }[theme];
    this.themeBtn.replaceChildren(icon(ICONS[theme]));
    this.themeBtn.title = tl; this.themeBtn.setAttribute('aria-label', tl);
    const fl = { auto: 'Effects: follow the system motion setting. Click for always on.', on: 'Effects: on. Click for off.', off: 'Effects: off. Click for the system setting.' }[fx];
    this.fxBtn.replaceChildren(icon({ auto: ICONS.fxAuto, on: ICONS.fxOn, off: ICONS.fxOff }[fx]));
    this.fxBtn.title = fl; this.fxBtn.setAttribute('aria-label', fl);
  }

  updateBar() {
    if (!this.need) return;
    const pend = pendingInstalls();
    this.need.replaceChildren(pend.length
      ? h('a', { class: 'pill-need', href: pend.length === 1 ? '#/approve/' + pend[0].id : '#/approve' }, h('span', { class: 'dot' }), pend.length + ' needs you')
      : '');
    this.status.hidden = !(store.failing || store.offline);
    this.status.textContent = store.offline ? 'offline, last known' : 'gateway unreachable';
    this.status.className = store.offline ? 'chip warn' : 'chip bad';
  }

  route() {
    if (!this.main) return;
    const hash = location.hash || '#/';
    const [, section, arg] = hash.split('?')[0].match(/^#\/([^/]*)\/?(.*)$/) || [];
    let view;
    const here = this.main.firstElementChild;
    if (section === 'discover' && here?.localName === 'cab-discover') {
      here.setRoute(decodeURIComponent(arg));
      this.markTabs(hash, section);
      return;
    }
    if (section === 'host') view = h('cab-host', { name: decodeURIComponent(arg) });
    else if (section === 'models') view = h('cab-models');
    else if (section === 'discover') view = h('cab-discover', arg ? { repo: decodeURIComponent(arg) } : {});
    else if (section === 'media') view = arg.startsWith('model/') ? h('cab-model') : arg.startsWith('task/') ? h('cab-media-task') : h('cab-media');
    else if (section === 'roles') view = h('cab-roles');
    else if (section === 'sharing') view = h('cab-sharing');
    else if (section === 'activity') view = h('cab-activity');
    else if (section === 'approve') view = h('cab-approve', arg ? { rid: arg } : {});
    else view = h('cab-fleet');
    this.main.replaceChildren(view);
    this.markTabs(hash, section);
    window.scrollTo(0, 0);
    this.updateBar();
  }

  markTabs(hash, section) {
    for (const a of this.tabs.children) {
      const here = a.getAttribute('href') === '#/' ? (!section || section === 'host') : hash.startsWith(a.getAttribute('href'));
      if (here) a.setAttribute('aria-current', 'page'); else a.removeAttribute('aria-current');
    }
  }
}
customElements.define('cab-app', CabApp);

import('/ui/views.js').catch((e) => { document.body.append('The cabinet could not load its pages: ' + e.message); });
import('/ui/browse.js').catch((e) => { document.body.append('The model browser could not load: ' + e.message); });
import('/ui/media.js').catch((e) => { document.body.append('The media page could not load: ' + e.message); });
import('/ui/sharing.js').catch((e) => { document.body.append('The sharing page could not load: ' + e.message); });
import('/ui/modelpage.js').catch((e) => { document.body.append('The model page could not load: ' + e.message); });
