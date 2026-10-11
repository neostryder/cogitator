// The Engine Cabinet's pages: fleet map, machine ledger, models and the page resolver, roles, and the install approval.

import { h, icon, ICONS, api, store, onData, hostList, pendingInstalls, mb, bytes, dur, short, toast, refresh } from '/ui/cabinet.js';

const EXTERNAL = { target: '_blank', rel: 'noopener noreferrer' };

// ---- shared pieces ----
function color(i) { return `var(--seg${(i % 6) + 1})`; }

function loadedModels(ledger) {
  return (ledger?.models || []).map((m, i) => ({ ...m, color: color(i) })).filter((m) => m.state === 'ready' || m.state === 'busy');
}

function segbar(ledger) {
  const budget = Math.max(ledger.budget_mb, 1);
  return h('div', { class: 'segbar', role: 'img', 'aria-label': `${mb(ledger.used_mb)} of ${mb(ledger.budget_mb)} in use` },
    loadedModels(ledger).filter((m) => m.memory_mb > 0).map((m) => h('i', { style: `width:${(m.memory_mb / budget) * 100}%;background:${m.color}`, title: `${m.id}: ${mb(m.memory_mb)}` })));
}

function dial(ledger) {
  const C = 2 * Math.PI * 70;
  const frac = Math.min(ledger.used_mb / Math.max(ledger.budget_mb, 1), 1);
  const ns = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(ns, 'svg');
  svg.setAttribute('viewBox', '0 0 180 180');
  svg.setAttribute('class', 'dial');
  svg.setAttribute('role', 'img');
  svg.setAttribute('aria-label', `${Math.round(frac * 100)} percent of the memory budget is in use`);
  const add = (tag, attrs, text) => {
    const el = document.createElementNS(ns, tag);
    for (const [k, v] of Object.entries(attrs)) el.setAttribute(k, v);
    if (text != null) el.textContent = text;
    svg.append(el);
    return el;
  };
  for (let i = 0; i < 36; i++) {
    const a = (i / 36) * 2 * Math.PI;
    const r1 = i % 3 === 0 ? 79 : 82;
    add('line', { class: 'tick', x1: 90 + Math.cos(a) * r1, y1: 90 + Math.sin(a) * r1, x2: 90 + Math.cos(a) * 86, y2: 90 + Math.sin(a) * 86 });
  }
  add('circle', { class: 'track', cx: 90, cy: 90, r: 70 });
  add('circle', { class: 'arc', cx: 90, cy: 90, r: 70, transform: 'rotate(-90 90 90)', stroke: frac > 0.9 ? 'var(--warn)' : 'var(--brass)', 'stroke-dasharray': `${frac * C} ${C}` });
  add('text', { class: 'big', x: 90, y: 92 }, Math.round(frac * 100) + '%');
  add('text', { class: 'small', x: 90, y: 112 }, 'of budget');
  return svg;
}

function legend(ledger) {
  const rows = loadedModels(ledger);
  if (!rows.length) return h('p', { class: 'muted' }, 'Nothing is loaded. The next request loads what it needs.');
  return h('div', { class: 'legend' }, rows.map((m) => h('div', { class: 'item' },
    h('span', { class: 'sw', style: `background:${m.color}` }), h('span', null, m.id), m.state === 'busy' ? h('span', { class: 'chip warn' }, 'busy') : null,
    h('span', { class: 'v' }, m.memory_mb ? mb(m.memory_mb) : 'CPU'))));
}

function figures(ledger) {
  const fig = (label, value) => h('div', { class: 'fig' }, h('span', { class: 'label' }, label), h('b', null, value));
  return h('div', { class: 'figures' }, fig('In use', mb(ledger.used_mb)), fig('Free', mb(ledger.free_mb)), fig('Budget', mb(ledger.budget_mb)));
}

/** What a request for a model would do to the ledger, by the arbiter's own rule: idle models no more important than the newcomer go first, least important then least recently used. */
export function forecast(ledger, memory, priority, id) {
  const models = ledger.models || [];
  if (models.some((m) => m.id === id && (m.state === 'ready' || m.state === 'busy'))) return { kind: 'ok', text: 'Already loaded, so a request is served at once.', victims: [] };
  if (memory > ledger.budget_mb) return { kind: 'bad', text: `It needs about ${mb(memory)} and this machine's budget is ${mb(ledger.budget_mb)}, so it can never load here.`, victims: [] };
  if (ledger.free_mb >= memory) return { kind: 'ok', text: `It would load at once: ${mb(ledger.free_mb)} is free and it needs about ${mb(memory)}. Nothing is unloaded.`, victims: [] };
  let free = ledger.free_mb;
  const victims = [];
  const candidates = models.filter((m) => m.state === 'ready' && m.priority >= priority).sort((a, b) => b.priority - a.priority || (b.idle_secs || 0) - (a.idle_secs || 0));
  for (const c of candidates) {
    victims.push(c);
    free += c.memory_mb;
    if (free >= memory) return { kind: 'warn', text: `It needs about ${mb(memory)} and ${mb(ledger.free_mb)} is free, so it would unload ${victims.map((v) => `${v.id} (idle ${dur(v.idle_secs)}, ${mb(v.memory_mb)})`).join(' and ')} first.`, victims };
  }
  return { kind: 'bad', text: 'There is no room right now: the models holding the memory are busy or more important. A request would be refused until one frees up.', victims: [] };
}

function nextToUnload(ledger) {
  const idle = (ledger?.models || []).filter((m) => m.state === 'ready' && m.memory_mb > 0 && m.unloads_in_secs != null);
  return idle.sort((a, b) => a.unloads_in_secs - b.unloads_in_secs)[0];
}

/** The GPU as the device reports it: each engine's real share, other programs, and the free space, with the drift the ledger does not know about. */
function vramPanel(host) {
  const v = host.vram;
  const d = v?.device;
  if (!d) return null;
  const total = Math.max(d.total_mb, 1);
  const index = new Map((host.ledger?.models || []).map((m, i) => [m.id, i]));
  const parts = [];
  for (const e of v.engines) if (e.real_mb) parts.push({ name: e.id, mb: e.real_mb, color: color(index.get(e.id) ?? 0), note: e.drift_mb != null && e.ledger_mb ? `ledger ${mb(e.ledger_mb)}` : '' });
  v.others.forEach((o, i) => parts.push({ name: o.count > 1 ? `${o.name} x${o.count}` : o.name, mb: o.mb, color: `color-mix(in srgb, var(--muted) ${72 - i * 8}%, transparent)`, outside: true, desktop: o.desktop }));
  const listed = parts.reduce((n, p) => n + p.mb, 0);
  const rest = Math.max(d.used_mb - listed, 0);
  const fig = (label, value) => h('div', { class: 'fig' }, h('span', { class: 'label' }, label), h('b', null, value));
  const bar = h('div', { class: 'segbar', role: 'img', 'aria-label': `${mb(d.used_mb)} of ${mb(d.total_mb)} in use on the GPU` },
    parts.map((p) => h('i', { style: `width:${(p.mb / total) * 100}%;background:${p.color}`, title: `${p.name}: ${mb(p.mb)}` })),
    rest > 0 ? h('i', { style: `width:${(rest / total) * 100}%;background:color-mix(in srgb, var(--muted) 30%, transparent)`, title: `Desktop, driver and small programs: ${mb(rest)}` }) : null);
  const rows = parts.map((p) => h('div', { class: 'item' }, h('span', { class: 'sw', style: `background:${p.color}` }), h('span', null, p.name), p.outside ? h('span', { class: 'chip quiet' }, p.desktop ? 'desktop' : 'not Cogitator') : null,
    h('span', { class: 'v' }, p.note ? `${mb(p.mb)}  (${p.note})` : mb(p.mb))));
  if (rest > 0) rows.push(h('div', { class: 'item' }, h('span', { class: 'sw', style: 'background:color-mix(in srgb, var(--muted) 30%, transparent)' }), h('span', null, 'Desktop, driver and small programs'), h('span', { class: 'v' }, mb(rest))));
  return h('section', { class: 'plate' },
    h('div', { class: 'plate-head' }, h('h2', null, 'Video memory'), h('span', { class: 'label' }, 'what the GPU reports')),
    h('div', { class: 'stack', style: 'gap:14px' }, bar,
      h('div', { class: 'legend' }, rows),
      h('div', { class: 'figures' }, fig('Used', mb(d.used_mb)), fig('Free', mb(d.free_mb)), fig('Total', mb(d.total_mb))),
      v.warnings.map((w) => h('div', { class: 'note warn' }, w)),
      v.per_process ? null : h('div', { class: 'note' }, 'Per-process numbers cannot be read on this machine, so only the device totals are shown.')));
}

function upChip(host) {
  return host.up ? h('span', { class: 'chip ok' }, 'up') : h('span', { class: 'chip bad' }, 'down');
}

class View extends HTMLElement {
  connectedCallback() {
    this.build?.();
    this.unsub = onData(() => this.tick());
    this.addEventListener('pointerdown', () => { this.pressed = true; });
    this.up = () => { this.pressed = false; };
    document.addEventListener('pointerup', this.up);
    document.addEventListener('pointercancel', this.up);
    // After a button does its work the page should update, so the button gives up focus.
    this.addEventListener('click', (e) => { if (e.target.closest?.('button')) setTimeout(() => document.activeElement?.blur?.(), 0); });
    this.tick(true);
  }
  disconnectedCallback() {
    this.unsub?.();
    document.removeEventListener('pointerup', this.up);
    document.removeEventListener('pointercancel', this.up);
  }
  tick(force) {
    // Idle clocks tick every poll; only the machine page shows them, so only it redraws for them.
    // The activity record changes with every request, so only the page that shows it redraws for it.
    const snapshot = () => JSON.stringify([store.hosts, store.installs, store.catalog, store.failing, this.showsActivity ? store.activity : null], (k, v) => (k === 'checked_secs_ago' || k === 'server_now_ms' || (!this.ticking && (k === 'idle_secs' || k === 'unloads_in_secs')) ? undefined : v));
    if (!force) {
      // Never redraw under a click in progress, or under a field or control the owner is using.
      const a = document.activeElement;
      if (this.pressed) return;
      if (a && a !== this && this.contains(a) && a.matches('input, select, textarea, button, a, summary')) return;
      if (snapshot() === this.sig) return;
    }
    this.sig = snapshot();
    this.live();
  }
  waiting() { return h('div', { class: 'empty' }, store.failing ? 'The gateway is not answering.' : 'Reading the fleet...'); }
}

// ---- the fleet map ----
class CabFleet extends View {
  live() {
    const hosts = hostList();
    if (!hosts.length) return this.replaceChildren(this.waiting());
    const up = hosts.filter((x) => x.up).length;
    const loaded = hosts.reduce((n, x) => n + loadedModels(x.ledger).length, 0);
    this.replaceChildren(
      h('div', { class: 'stack' },
        h('div', null, h('h1', null, 'The fleet'), h('p', { class: 'muted' }, `${hosts.length} machine${hosts.length === 1 ? '' : 's'}, ${up} up, ${loaded} model${loaded === 1 ? '' : 's'} loaded.`)),
        h('div', { class: 'grid' }, hosts.map((x) => this.plate(x)))));
  }
  plate(x) {
    const body = [];
    if (!x.up) body.push(h('div', { class: 'note bad' }, x.error || 'No answer.'));
    else if (!x.ledger) body.push(h('div', { class: 'note' }, 'Its memory is not visible: this machine has no manage key for it.'));
    else {
      body.push(h('div', { class: 'meter' }, segbar(x.ledger), figures(x.ledger)));
      const rows = loadedModels(x.ledger);
      body.push(rows.length ? h('p', { class: 'muted mono' }, rows.map((m) => m.id).join('  ')) : h('p', { class: 'muted' }, 'Nothing loaded.'));
      const gpu = x.vram?.device;
      if (gpu) body.push(h('p', { class: 'row muted' }, `GPU ${mb(gpu.used_mb)} of ${mb(gpu.total_mb)}`, x.vram.warnings.length ? h('span', { class: 'chip warn', title: x.vram.warnings.join(' ') }, `${x.vram.warnings.length} to look at`) : null));
    }
    return h('a', { class: 'plate link', href: '#/host/' + encodeURIComponent(x.name), style: 'color:inherit;display:block' },
      h('div', { class: 'plate-head' }, h('h2', null, x.name), h('span', { class: 'row' }, x.self ? h('span', { class: 'label' }, 'this machine') : null, upChip(x))),
      body);
  }
}
customElements.define('cab-fleet', CabFleet);

// ---- one machine ----
class CabHost extends View {
  build() { this.pick = null; this.ticking = true; }
  get hostName() { return this.getAttribute('name'); }
  live() {
    const host = hostList().find((x) => x.name === this.hostName);
    if (!host) return this.replaceChildren(store.hosts ? h('div', { class: 'empty' }, `No machine named ${this.hostName}. `, h('a', { href: '#/' }, 'Back to the fleet')) : this.waiting());
    const l = host.ledger;
    const parts = [h('div', null,
      h('p', { class: 'label' }, h('a', { href: '#/' }, 'Fleet'), ' / ', host.self ? 'this machine' : 'peer'),
      h('div', { class: 'row' }, h('h1', null, host.name), upChip(host)))];
    if (!host.up) parts.push(h('div', { class: 'note bad' }, host.error || 'No answer.'));
    if (!host.self && host.url) parts.push(h('p', { class: 'muted' }, 'Its own cabinet: ', h('a', { href: host.url.replace(/\/$/, '') + '/', ...EXTERNAL }, host.url.replace(/\/$/, ''))));
    if (l) {
      const next = nextToUnload(l);
      parts.push(h('section', { class: 'plate' },
        h('div', { class: 'plate-head' }, h('h2', null, 'Memory ledger'), h('span', { class: 'label' }, 'budget set by the arbiter')),
        h('div', { class: 'dialwrap' }, dial(l), h('div', { class: 'stack', style: 'gap:14px' }, segbar(l), legend(l), figures(l))),
        next ? h('div', { class: 'note' }, `Next to unload if nothing asks for it: `, h('b', null, next.id), ` in ${dur(next.unloads_in_secs)} (idle ${dur(next.idle_secs)} of a ${dur(next.idle_ttl_secs)} limit).`) : null));
      if (host.self) parts.push(vramPanel(host));
      parts.push(this.engines(host, l));
      if (host.self) parts.push(this.ask(l));
    } else if (host.up) {
      parts.push(h('div', { class: 'note' }, 'Its memory is not visible: this machine has no manage key for it. What it serves:'));
      parts.push(h('div', { class: 'plate' }, h('div', { class: 'legend' }, (host.models || []).map((m) => h('div', { class: 'item' }, h('span', null, m.id), h('span', { class: 'v' }, m.state || ''))))));
    }
    if (host.self && host.roles?.length) parts.push(h('p', null, h('a', { href: '#/roles' }, `${host.roles.length} role${host.roles.length === 1 ? '' : 's'} on this machine`)));
    this.replaceChildren(h('div', { class: 'stack' }, parts));
  }
  engines(host, l) {
    const rows = l.models.map((m) => {
      const loaded = m.state === 'ready' || m.state === 'busy';
      const chip = m.yielded ? h('span', { class: 'chip warn', title: m.yielded.join(', ') }, 'stepped aside') : m.state === 'busy' ? h('span', { class: 'chip warn' }, `busy (${m.in_flight})`) : loaded ? h('span', { class: 'chip ok' }, m.elastic ? 'always on, shares the device' : m.resident ? 'always on' : 'loaded') : h('span', { class: 'chip quiet' }, m.resident ? 'starting' : 'not loaded');
      const act = host.self && m.state === 'ready' && !m.resident
        ? h('button', { type: 'button', onclick: async (e) => {
          e.target.disabled = true;
          try { await api('/api/v1/unload', { method: 'POST', body: { model: m.id } }); toast(`${m.id} unloaded.`); } catch (ex) { toast(ex.message, true); }
          refresh();
        } }, 'Unload')
        : null;
      return h('tr', null,
        h('td', null, h('span', { class: 'mono' }, m.id)), h('td', null, chip),
        h('td', { class: 'num' }, m.memory_mb ? mb(m.memory_mb) : 'CPU'),
        h('td', { class: 'num hide-sm' }, m.priority),
        h('td', { class: 'num hide-sm' }, m.unloads_in_secs != null ? 'unloads in ' + dur(m.unloads_in_secs) : ''),
        h('td', { class: 'num' }, act));
    });
    return h('section', { class: 'plate' },
      h('div', { class: 'plate-head' }, h('h2', null, 'Engines'), h('span', { class: 'label' }, 'priority 0 is evicted last')),
      h('div', { class: 'scroll' }, h('table', null,
        h('thead', null, h('tr', null, h('th', null, 'Model'), h('th', null, 'State'), h('th', { class: 'num' }, 'Memory'), h('th', { class: 'num hide-sm' }, 'Priority'), h('th', { class: 'num hide-sm' }, 'Idle clock'), h('th'))),
        h('tbody', null, rows))));
  }
  ask(l) {
    const candidates = l.models.filter((m) => m.state === 'installed');
    if (!candidates.length) return null;
    if (!this.pick || !candidates.some((m) => m.id === this.pick)) this.pick = candidates[0].id;
    const out = h('div');
    const draw = () => {
      const m = l.models.find((x) => x.id === this.pick);
      const f = forecast(l, m.memory_mb, m.priority, m.id);
      out.replaceChildren(h('div', { class: 'note ' + f.kind }, f.text));
    };
    const sel = h('select', { 'aria-label': 'Model to ask for', onchange: (e) => { this.pick = e.target.value; draw(); } },
      candidates.map((m) => h('option', { value: m.id, selected: m.id === this.pick }, `${m.id} (${m.memory_mb ? mb(m.memory_mb) : 'CPU'})`)));
    draw();
    return h('section', { class: 'plate' },
      h('div', { class: 'plate-head' }, h('h2', null, 'If a model were requested'), h('span', { class: 'label' }, 'a forecast, nothing happens')),
      sel, out);
  }
}
customElements.define('cab-host', CabHost);

// ---- roles ----
class CabRoles extends View {
  live() {
    const hosts = hostList();
    const me = hosts.find((x) => x.self);
    if (!me) return this.replaceChildren(this.waiting());
    const state = (member) => {
      const [model, peer] = member.split('@');
      if (peer) {
        const p = hosts.find((x) => x.name === peer);
        return !p ? h('span', { class: 'chip bad' }, 'no such peer') : p.up ? h('span', { class: 'chip ok' }, `on ${peer}`) : h('span', { class: 'chip bad' }, `${peer} is down`);
      }
      const m = me.ledger?.models.find((x) => x.id === model);
      if (!m) return h('span', { class: 'chip warn' }, 'not installed');
      return m.state === 'installed' ? h('span', { class: 'chip quiet' }, 'installed, not loaded') : h('span', { class: 'chip ok' }, 'loaded');
    };
    const plates = me.roles.map((r) => h('section', { class: 'plate' },
      h('div', { class: 'plate-head' }, h('h2', null, r.name), r.refuses_degrade ? h('span', { class: 'chip warn' }, 'never degrades') : h('span', { class: 'label' }, 'falls back in order')),
      h('ol', { class: 'steps' }, r.chain.map((member, i) => h('li', null, h('span', { class: 'mono' }, member), ' ', state(member), i === 0 ? h('span', { class: 'faint' }, '  first choice') : null)))));
    this.replaceChildren(h('div', { class: 'stack' },
      h('div', null, h('h1', null, 'Roles'), h('p', { class: 'muted' }, 'A role is a name clients ask for. It tries its models in order and skips one that is down, so a client keeps one address when a machine drops. Other machines show their own roles on their own cabinets.')),
      plates.length ? h('div', { class: 'grid' }, plates) : h('div', { class: 'empty plate' }, 'This machine has no roles.')));
  }
}
customElements.define('cab-roles', CabRoles);

// ---- models, the catalog and the page resolver ----
class CabModels extends View {
  build() {
    this.resolved = null;
    this.input = h('input', { type: 'text', inputmode: 'url', spellcheck: 'false', placeholder: 'https://huggingface.co/owner/model, or just owner/model', 'aria-label': 'Hugging Face model page', autocomplete: 'off' });
    this.go = h('button', { class: 'primary', type: 'submit' }, 'Read the page');
    this.out = h('div');
    this.cat = h('div');
    const form = h('form', { class: 'row grow', onsubmit: (e) => { e.preventDefault(); this.resolve(this.input.value); } }, this.input, this.go);
    this.append(h('div', { class: 'stack' },
      h('div', null, h('h1', null, 'Models'), h('p', { class: 'muted' }, 'Models this machine can install, each pinned to an exact commit with the publisher\'s file hashes. Paste a Hugging Face page to add one.')),
      h('section', { class: 'plate' },
        h('div', { class: 'plate-head' }, h('h2', null, 'Add from a Hugging Face page'), h('span', { class: 'label' }, 'reads the page, changes nothing')),
        form, this.out),
      this.cat));
  }
  async resolve(url) {
    if (!url.trim()) return;
    this.input.value = url;
    this.go.disabled = true;
    this.out.replaceChildren(h('p', { class: 'muted' }, 'Reading the page, its files and its card...'));
    try {
      this.resolved = await api('/api/v1/resolve', { method: 'POST', body: { url } });
      this.out.replaceChildren(this.resultView(this.resolved));
    } catch (e) {
      this.out.replaceChildren(h('div', { class: 'note bad' }, e.message));
    }
    this.go.disabled = false;
  }
  resultView(r) {
    const self = hostList().find((x) => x.self)?.name;
    const parts = [];
    parts.push(h('div', { class: 'row', style: 'margin-top:14px' },
      h('h3', null, h('a', { href: r.url, ...EXTERNAL }, r.repo)),
      h('span', { class: 'chip quiet' }, r.kind), h('span', { class: 'label' }, 'commit ' + r.revision.slice(0, 7)), h('span', { class: 'label' }, r.license),
      r.downloads != null ? h('span', { class: 'label' }, r.downloads.toLocaleString() + ' downloads') : null));

    // recency
    const rc = r.recency;
    const when = rc.last_modified ? new Date(rc.last_modified).toLocaleDateString(undefined, { year: 'numeric', month: 'short', day: 'numeric' }) : 'an unknown date';
    const verdict = { fresh: ['ok', 'recently updated'], aging: ['warn', 'not updated this year'], stale: ['warn', 'not updated for over a year'], 'newer-exists': ['warn', 'a newer one exists'], unknown: ['quiet', 'age unknown'] }[rc.verdict] || ['quiet', rc.verdict];
    parts.push(h('div', { class: 'row' }, h('span', { class: 'chip ' + verdict[0] }, verdict[1]), h('span', { class: 'muted' }, `Last updated ${when}${rc.age_days != null ? ` (${rc.age_days} days ago)` : ''}.`)));
    if (rc.newer.length) {
      parts.push(h('div', { class: 'note warn' }, 'A newer release of this family looks to exist. Nothing switches on its own; look at it if you want it:',
        h('div', { class: 'row', style: 'margin-top:8px' }, rc.newer.map((n) => h('button', { type: 'button', onclick: () => this.resolve('https://huggingface.co/' + n.repo) }, n.repo)))));
    }
    if (rc.notes.length) parts.push(h('div', { class: 'note warn' }, 'The model card mentions a replacement or end of support: ', rc.notes.map((n) => h('div', null, h('q', null, n)))));
    if (r.base_model) parts.push(h('p', { class: 'muted' }, 'Derived from ', h('span', { class: 'mono' }, r.base_model), '. These files are the publisher\'s conversion, not the original authors\'.'));

    if (!r.servable) {
      parts.push(h('div', { class: 'note bad' }, r.not_servable_reason || 'Cogitator cannot serve this page.'));
      return h('div', { class: 'stack', style: 'gap:10px' }, parts);
    }
    if (r.kind === 'speech' || r.kind === 'speech-diarize') parts.push(h('div', { class: 'note' }, 'A speech model: only some architectures are tested here (parakeet, Qwen3-ASR, MOSS). An untested one may fail to start; the install itself is safe.'));

    // per machine
    const usable = r.variants.filter((v) => v.shards === 1 && v.sha256);
    const selfPick = r.hosts.find((x) => x.host === self)?.pick;
    this.chosen = selfPick?.path || usable[0]?.path;
    parts.push(h('div', { class: 'scroll' }, h('table', null,
      h('thead', null, h('tr', null, h('th', null, 'Machine'), h('th', { class: 'hide-sm' }, 'Budget'), h('th', null, 'Best variant here'), h('th', null, 'Why'))),
      h('tbody', null, r.hosts.map((x) => h('tr', null,
        h('td', null, h('span', { class: 'mono' }, x.host), ' ', x.up ? null : h('span', { class: 'chip bad' }, 'down')),
        h('td', { class: 'hide-sm mono' }, x.budget_mb ? `${mb(x.budget_mb)} (${mb(x.free_mb)} free)` : '-'),
        h('td', null, x.pick ? h('span', null, h('b', null, x.pick.quant), ' ', h('span', { class: 'muted mono' }, '~' + mb(x.pick.est_mb))) : h('span', { class: 'muted' }, 'none')),
        h('td', { class: 'muted' }, x.pick ? x.pick.reason : x.note)))))));
    parts.push(h('p', { class: 'faint' }, 'Quality order and memory are estimates from general llama.cpp experience: weights and projector plus 15 percent and a cache allowance. The pick follows each machine\'s memory budget; override it below.'));

    // variants
    parts.push(h('details', null, h('summary', { class: 'label', style: 'cursor:pointer' }, `All ${r.variants.length} variants in the repository`),
      h('div', { class: 'scroll' }, h('table', null,
        h('thead', null, h('tr', null, h('th', null, 'File'), h('th', { class: 'num' }, 'Size'), h('th', { class: 'num' }, 'Memory'), h('th', { class: 'hide-sm' }, 'sha256'))),
        h('tbody', null, r.variants.map((v) => h('tr', null,
          h('td', null, h('span', { class: 'mono' }, v.path), v.shards > 1 ? h('span', { class: 'chip warn' }, `${v.shards} shards, not supported`) : null),
          h('td', { class: 'num' }, bytes(v.size)), h('td', { class: 'num' }, '~' + mb(v.est_mb)), h('td', { class: 'hash hide-sm' }, short(v.sha256)))))))));

    // pin
    if (r.in_catalog) {
      parts.push(h('div', { class: 'note ok' }, `This repository is already in the catalog as ${r.in_catalog}. `, h('a', { href: '#/models' }, 'See it below.')));
      return h('div', { class: 'stack', style: 'gap:10px' }, parts);
    }
    const idIn = h('input', { value: r.suggested_id, 'aria-label': 'Catalog id', pattern: '[a-z0-9][a-z0-9._-]*' });
    const titleIn = h('input', { value: r.suggested_title, 'aria-label': 'Title' });
    const sel = h('select', { 'aria-label': 'Variant to pin', onchange: (e) => { this.chosen = e.target.value; } },
      usable.map((v) => h('option', { value: v.path, selected: v.path === this.chosen }, `${v.quant}  ${bytes(v.size)}  (~${mb(v.est_mb)})`)));
    const pinBtn = h('button', { class: 'primary', type: 'button', onclick: async () => {
      const v = usable.find((x) => x.path === this.chosen);
      const files = [{ path: v.path, sha256: v.sha256 }];
      if (r.mmproj && r.mmproj.sha256) files.push({ path: r.mmproj.path, sha256: r.mmproj.sha256 });
      pinBtn.disabled = true;
      try {
        await api('/api/v1/pin', { method: 'POST', body: { repo: r.repo, revision: r.revision, id: idIn.value.trim(), title: titleIn.value.trim(), kind: r.kind, files } });
        const req = await api('/v1/cogitator/installs', { method: 'POST', body: { catalog_id: idIn.value.trim() } });
        toast('Pinned. Review it and approve to download.');
        refresh();
        location.hash = '#/approve/' + req.id;
      } catch (e) {
        toast(e.message, true);
        pinBtn.disabled = false;
      }
    } }, 'Pin it and review the install');
    parts.push(h('div', { class: 'plate', style: 'background:var(--well)' },
      h('div', { class: 'plate-head' }, h('h3', null, `Pin on ${self || 'this machine'}`), h('span', { class: 'label' }, 'commit and hashes captured now')),
      h('div', { class: 'stack', style: 'gap:10px' },
        h('label', { class: 'field' }, h('span', { class: 'label' }, 'Variant'), sel),
        h('div', { class: 'row grow' }, h('label', { class: 'field' }, h('span', { class: 'label' }, 'Catalog id'), idIn), h('label', { class: 'field' }, h('span', { class: 'label' }, 'Title'), titleIn)),
        r.mmproj ? h('p', { class: 'muted' }, 'The vision projector ', h('span', { class: 'mono' }, r.mmproj.path), ' comes with it.') : null,
        h('p', { class: 'muted' }, 'Pinning records this commit and the publisher\'s sha256 of each file. A download that differs is refused. It does not download anything yet; you approve that on the next page. Other machines pin from their own cabinets.'),
        h('div', null, pinBtn))));
    return h('div', { class: 'stack', style: 'gap:10px' }, parts);
  }
  live() {
    const hosts = hostList();
    if (!hosts.length) return this.cat.replaceChildren(this.waiting());
    const byModel = (id) => [...store.installs].reverse().find((r) => r.catalog_id === id);
    const rows = store.catalog.map((m) => {
      const req = byModel(m.id);
      let status;
      if (m.installed) status = h('span', { class: 'chip ok' }, 'installed');
      else if (req?.status === 'pending') status = h('a', { class: 'chip warn', href: '#/approve/' + req.id }, 'waiting for you');
      else if (req?.status === 'approved') status = h('span', { class: 'chip warn' }, 'downloading');
      else if (req?.status === 'failed') status = h('span', { class: 'chip bad', title: req.error || '' }, 'failed');
      else status = null;
      const install = !m.installed && (!req || req.status === 'denied' || req.status === 'failed' || req.status === 'done')
        ? h('button', { type: 'button', onclick: async (e) => {
          e.target.disabled = true;
          try { const r = await api('/v1/cogitator/installs', { method: 'POST', body: { catalog_id: m.id } }); refresh(); location.hash = '#/approve/' + r.id; } catch (ex) { toast(ex.message, true); e.target.disabled = false; }
        } }, 'Install')
        : null;
      return h('tr', null,
        h('td', null, h('b', null, m.title), h('div', { class: 'faint mono' }, m.id), m.origin ? h('div', null, h('span', { class: 'chip quiet' }, 'added by you')) : null),
        h('td', { class: 'hide-sm' }, m.kind), h('td', { class: 'num' }, mb(m.size_mb)),
        h('td', { class: 'hide-sm', style: 'white-space:nowrap' }, m.license), h('td', null, status), h('td', { class: 'num' }, install));
    });
    this.cat.replaceChildren(h('section', { class: 'plate' },
      h('div', { class: 'plate-head' }, h('h2', null, 'Catalog'), h('span', { class: 'label' }, `${store.catalog.length} pinned models`)),
      h('div', { class: 'scroll' }, h('table', null,
        h('thead', null, h('tr', null, h('th', null, 'Model'), h('th', { class: 'hide-sm' }, 'Kind'), h('th', { class: 'num' }, 'Download'), h('th', { class: 'hide-sm' }, 'License'), h('th', null, 'Status'), h('th'))),
        h('tbody', null, rows)))));
  }
}
customElements.define('cab-models', CabModels);

// ---- the install approval ----
class CabApprove extends View {
  live() {
    const hosts = hostList();
    if (!hosts.length) return this.replaceChildren(this.waiting());
    const rid = this.getAttribute('rid');
    if (!rid) return this.replaceChildren(this.list());
    const req = store.installs.find((r) => r.id === rid);
    if (!req) return this.replaceChildren(h('div', { class: 'empty' }, 'No such request. ', h('a', { href: '#/approve' }, 'See all requests')));
    const entry = store.catalog.find((m) => m.id === req.catalog_id);
    const me = hosts.find((x) => x.self);
    const total = entry ? entry.files.reduce((n, f) => n + f.size, 0) : req.size_mb * 1e6;
    const f = me.ledger && entry ? forecast(me.ledger, entry.memory_mb, entry.priority ?? 1, entry.id) : null;

    const state = {
      pending: h('span', { class: 'chip warn' }, 'needs you'),
      approved: h('span', { class: 'chip warn' }, 'downloading'),
      done: h('span', { class: 'chip ok' }, 'installed'),
      failed: h('span', { class: 'chip bad' }, 'failed'),
      denied: h('span', { class: 'chip quiet' }, 'declined'),
    }[req.status];

    const main = [
      h('section', { class: 'plate' },
        h('div', { class: 'plate-head' }, h('span', { class: 'label' }, 'Request'), state),
        h('h1', { style: 'margin-bottom:6px' }, req.title),
        h('p', { class: 'muted' }, `${req.requested_by} asked to install this ${req.kind} model on ${me.name}.`)),
      h('section', { class: 'plate' },
        h('div', { class: 'plate-head' }, h('h2', null, 'Where it comes from')),
        h('dl', { class: 'facts' },
          h('dt', null, 'Source'), h('dd', null, entry?.origin ? h('a', { href: entry.origin, ...EXTERNAL }, req.source) : req.source),
          entry ? [h('dt', null, 'Commit'), h('dd', { class: 'mono' }, entry.revision), h('dt', null, 'License'), h('dd', null, entry.license), h('dt', null, 'Derived from'), h('dd', null, entry.base)] : null,
          h('dt', null, 'Provenance'), h('dd', null, req.provenance),
          h('dt', null, 'Files'), h('dd', null, entry ? entry.files.map((x) => h('div', { style: 'margin-bottom:8px' }, h('span', { class: 'mono' }, x.path), ' ', h('span', { class: 'muted' }, `${bytes(x.size)}, ${x.role}`), h('div', { class: 'hash' }, 'sha256 ' + x.sha256))) : 'not in the catalog'))),
      h('section', { class: 'plate' },
        h('div', { class: 'plate-head' }, h('h2', null, 'What happens on approve')),
        h('ol', { class: 'steps' },
          h('li', null, `Downloads ${entry ? entry.files.length : ''} file${entry && entry.files.length === 1 ? '' : 's'} (${bytes(total)}) from Hugging Face at that exact commit.`),
          h('li', null, 'Checks every file against the sha256 above and deletes any file that differs.'),
          h('li', null, `Registers it as ${req.catalog_id}, reserving about ${mb(entry?.memory_mb)} when loaded. It loads on its first request, not now.`),
          h('li', null, 'Declining discards the request. Nothing is downloaded either way until you approve.'))),
    ];
    if (req.status === 'approved') main.push(h('div', { class: 'plate' }, h('div', { class: 'plate-head' }, h('h2', null, 'Downloading')), h('div', { class: 'progress' }, h('i')), h('p', { class: 'muted', style: 'margin-top:8px' }, 'The download runs in the background; this page updates when it ends.')));
    if (req.status === 'failed') main.push(h('div', { class: 'note bad' }, req.error || 'The install failed.'));
    if (req.status === 'done') main.push(h('div', { class: 'note ok' }, `Installed${req.served_as ? ' and serving as ' + req.served_as : ''}. `, h('a', { href: '#/host/' + encodeURIComponent(me.name) }, 'See it on the ledger')));
    if (req.status === 'pending') {
      const act = (path, done) => async (e) => {
        e.target.disabled = true;
        try { await api(`/api/v1/installs/${req.id}/${path}`, { method: 'POST' }); toast(done); refresh(); } catch (ex) { toast(ex.message, true); e.target.disabled = false; }
      };
      main.push(h('section', { class: 'plate' },
        h('div', { class: 'plate-head' }, h('h2', null, 'Your word')),
        h('div', { class: 'row' }, h('button', { class: 'primary', type: 'button', onclick: act('approve', 'Approved. Downloading.') }, 'Approve'),
          h('button', { class: 'danger', type: 'button', onclick: act('deny', 'Declined.') }, 'Decline'))));
    }

    const side = h('aside', { class: 'plate' },
      h('div', { class: 'plate-head' }, h('h2', null, me.name + ' right now')),
      me.ledger ? h('div', { class: 'stack', style: 'gap:12px' }, h('div', { class: 'meter' }, segbar(me.ledger), figures(me.ledger)), legend(me.ledger),
        f ? h('div', { class: 'note ' + f.kind }, f.text) : null,
        h('p', { class: 'faint' }, 'The forecast follows the arbiter\'s rule at the priority this machine gives such a model; memory for a model not yet loaded is an estimate.')) : h('p', { class: 'muted' }, 'Memory is not visible.'));
    this.replaceChildren(h('div', { class: 'stack' },
      h('p', { class: 'label' }, h('a', { href: '#/approve' }, 'Requests'), ' / ' + req.id),
      h('div', { class: 'split' }, h('div', { class: 'stack' }, main), side)));
  }
  list() {
    const rows = [...store.installs].reverse().map((r) => h('tr', null,
      h('td', null, h('a', { href: '#/approve/' + r.id }, r.title)), h('td', { class: 'hide-sm' }, r.requested_by),
      h('td', { class: 'num' }, mb(r.size_mb)), h('td', null, r.status === 'pending' ? h('span', { class: 'chip warn' }, 'needs you') : h('span', { class: 'chip ' + (r.status === 'done' ? 'ok' : r.status === 'failed' ? 'bad' : 'quiet') }, r.status))));
    return h('div', { class: 'stack' },
      h('div', null, h('h1', null, 'Install requests'), h('p', { class: 'muted' }, pendingInstalls().length ? 'These wait for your approval.' : 'Nothing is waiting for you.')),
      rows.length ? h('section', { class: 'plate' }, h('div', { class: 'scroll' }, h('table', null, h('thead', null, h('tr', null, h('th', null, 'Model'), h('th', { class: 'hide-sm' }, 'Asked by'), h('th', { class: 'num' }, 'Download'), h('th', null, 'Status'))), h('tbody', null, rows)))) : h('div', { class: 'empty plate' }, 'No requests yet. An agent asks for a model, or you add one from the Models page.'));
  }
}
customElements.define('cab-approve', CabApprove);

// ---- who is using this machine ----
const SVGNS = 'http://www.w3.org/2000/svg';

/** One bar per minute; the tallest minute sets the scale, so a quiet caller still shows its shape. */
function spark(values, label) {
  const peak = Math.max(...values, 1);
  const svg = document.createElementNS(SVGNS, 'svg');
  svg.setAttribute('viewBox', `0 0 ${values.length * 4} 20`);
  svg.setAttribute('preserveAspectRatio', 'none');
  svg.setAttribute('class', 'spark');
  svg.setAttribute('role', 'img');
  svg.setAttribute('aria-label', label);
  values.forEach((n, i) => {
    if (!n) return;
    const height = Math.max(2, (n / peak) * 20);
    const bar = document.createElementNS(SVGNS, 'rect');
    bar.setAttribute('x', i * 4 + 0.5); bar.setAttribute('y', 20 - height); bar.setAttribute('width', 3); bar.setAttribute('height', height);
    svg.append(bar);
  });
  return svg;
}

const clock = (ms) => new Date(ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit' });
function ago(ms) {
  const s = Math.max(0, Math.round((Date.now() - store.skew - ms) / 1000));
  return s < 5 ? 'just now' : dur(s) + ' ago';
}
const ms = (n) => (n < 1000 ? n + ' ms' : (n / 1000).toFixed(1) + ' s');

function outcome(e) {
  if (e.status < 400) return null;
  return h('span', { class: 'chip ' + (e.status === 503 ? 'warn' : 'bad'), title: 'HTTP ' + e.status }, e.error || e.status);
}

/** Who asked for what, which request started each engine, and how busy each key has been. */
class CabActivity extends View {
  build() { this.showsActivity = true; this.ticking = true; }
  live() {
    const a = store.activity;
    if (!a) return this.replaceChildren(this.waiting());
    const me = hostList().find((x) => x.self);
    const wakeOf = new Map();
    for (const w of a.wakes) if (!wakeOf.has(w.model)) wakeOf.set(w.model, w);
    const loaded = loadedModels(me?.ledger);
    const whyLoaded = loaded.length
      ? h('div', { class: 'legend' }, loaded.map((m) => {
        const w = wakeOf.get(m.id);
        return h('div', { class: 'item' }, h('span', { class: 'sw', style: `background:${m.color}` }), h('span', null, m.id),
          h('span', { class: 'v' }, w ? `${w.caller}, ${ago(w.at_ms)}${w.asked !== w.model ? ', asking for ' + w.asked : ''}` : 'no wake-up on record'));
      }))
      : h('p', { class: 'muted' }, 'Nothing is loaded, so nothing is being kept awake.');
    const callers = a.callers.map((c) => h('tr', null,
      h('td', null, c.name, c.low ? h('span', { class: 'chip quiet', style: 'margin-left:8px' }, 'low') : null),
      h('td', { class: 'hide-sm' }, spark(c.spark, `${c.name}: ${c.hour} requests in the last hour`)),
      h('td', { class: 'num' }, c.hour), h('td', { class: 'num' }, c.total), h('td', { class: 'num' }, c.woke || '-'),
      h('td', { class: 'num' }, c.errors ? h('span', { class: 'chip bad' }, c.errors) : '-'), h('td', { class: 'num hide-sm' }, ago(c.last_ms))));
    const wakes = a.wakes.map((w) => h('tr', null,
      h('td', { class: 'mono' }, clock(w.at_ms)), h('td', null, w.caller), h('td', null, w.model, w.asked !== w.model ? h('span', { class: 'faint' }, ' (asked for ' + w.asked + ')') : null),
      h('td', { class: 'num' }, ms(w.ms))));
    const recent = a.recent.map((e) => h('tr', null,
      h('td', { class: 'mono' }, clock(e.at_ms)), h('td', null, e.caller, e.low ? h('span', { class: 'chip quiet', style: 'margin-left:8px' }, 'low') : null),
      h('td', { class: 'hide-sm' }, e.kind), h('td', null, e.asked || '-', e.model && e.model !== e.asked ? h('span', { class: 'faint' }, ' -> ' + e.model) : null),
      h('td', null, outcome(e), e.woke ? h('span', { class: 'chip quiet' }, 'woke it') : null, e.degraded ? h('span', { class: 'chip quiet' }, 'fallback') : null),
      h('td', { class: 'num' }, ms(e.ms))));
    const table = (head, rows, empty) => rows.length
      ? h('div', { class: 'scroll' }, h('table', null, h('thead', null, h('tr', null, head)), h('tbody', null, rows)))
      : h('p', { class: 'muted' }, empty);
    const th = (text, cls) => h('th', cls ? { class: cls } : null, text);
    this.replaceChildren(h('div', { class: 'stack' },
      h('div', null, h('h1', null, 'Activity'),
        h('p', { class: 'muted' }, a.total ? `${a.total} request${a.total === 1 ? '' : 's'} on record, the oldest from ${clock(a.since_ms)}. The record lives in memory, so a restart empties it.` : 'No requests yet.')),
      h('section', { class: 'plate' },
        h('div', { class: 'plate-head' }, h('h2', null, 'Why it is loaded'), h('span', { class: 'label' }, 'the request that started each engine')),
        h('div', { class: 'stack', style: 'gap:14px' }, whyLoaded,
          h('div', { class: 'row' }, spark(a.spark, 'All requests, one bar per minute for the last hour'), h('span', { class: 'label' }, 'all requests, last hour')))),
      h('section', { class: 'plate' },
        h('div', { class: 'plate-head' }, h('h2', null, 'Keys'), h('span', { class: 'label' }, 'busiest in the last hour first')),
        table([th('Key'), th('Last hour', 'hide-sm'), th('Hour', 'num'), th('Total', 'num'), th('Woke', 'num'), th('Failed', 'num'), th('Last', 'num hide-sm')], callers, 'No keys have made a request yet.')),
      h('section', { class: 'plate' },
        h('div', { class: 'plate-head' }, h('h2', null, 'Wake-ups'), h('span', { class: 'label' }, 'requests that started an engine')),
        table([th('When'), th('Key'), th('Engine'), th('Took', 'num')], wakes, 'No request has had to start an engine since the record began.')),
      h('section', { class: 'plate' },
        h('div', { class: 'plate-head' }, h('h2', null, 'Recent requests'), h('span', { class: 'label' }, 'newest first')),
        table([th('When'), th('Key'), th('Call', 'hide-sm'), th('Asked for'), th('Result'), th('Took', 'num')], recent, 'Nothing has been asked yet.'))));
  }
}
customElements.define('cab-activity', CabActivity);
