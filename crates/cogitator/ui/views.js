// The Engine Cabinet's pages: fleet map, machine ledger, models and the page resolver, roles, and the install approval.

import { h, icon, ICONS, api, store, onData, hostList, pendingInstalls, mb, bytes, dur, short, toast, refresh, mediaFixture } from '/ui/cabinet.js';

const EXTERNAL = { target: '_blank', rel: 'noopener noreferrer' };

// ---- shared pieces ----
function color(i) { return `var(--seg${(i % 6) + 1})`; }

function loadedModels(ledger) {
  return (ledger?.models || []).map((m, i) => ({ ...m, color: color(i) })).filter((m) => m.state === 'ready' || m.state === 'busy');
}

function segbar(ledger) {
  const budget = Math.max(ledger.budget_mb, 1);
  return h('div', { class: 'segbar', role: 'img', 'aria-label': `${mb(ledger.used_mb)} of ${mb(ledger.budget_mb)} in use` },
    loadedModels(ledger).filter((m) => m.memory_mb > 0).map((m) => h('i', { style: `width:${(m.memory_mb / budget) * 100}%;background:${m.color}`, title: `${m.id}: ${mb(m.memory_mb)}` })),
    ledger.leased_mb ? h('i', { style: `width:${(ledger.leased_mb / budget) * 100}%;background:var(--muted)`, title: `Held for memory leases: ${mb(ledger.leased_mb)}` }) : null);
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
  if (!rows.length && !ledger.leased_mb) return h('p', { class: 'muted' }, 'Nothing is loaded. The next request loads what it needs.');
  return h('div', { class: 'legend' }, rows.map((m) => h('div', { class: 'item' },
    h('span', { class: 'sw', style: `background:${m.color}` }), h('span', null, m.id), m.state === 'busy' ? h('span', { class: 'chip warn' }, 'busy') : null,
    h('span', { class: 'v' }, m.memory_mb ? mb(m.memory_mb) : 'CPU'))),
    ledger.leased_mb ? h('div', { class: 'item' }, h('span', { class: 'sw', style: 'background:var(--muted)' }), h('span', null, 'Held for memory leases'), h('span', { class: 'v' }, mb(ledger.leased_mb))) : null);
}

function figures(ledger) {
  const fig = (label, value) => h('div', { class: 'fig' }, h('span', { class: 'label' }, label), h('b', null, value));
  return h('div', { class: 'figures' }, fig('In use', mb(ledger.used_mb)), fig('Free', mb(ledger.free_mb)), ledger.leased_mb ? fig('Leased', mb(ledger.leased_mb)) : null, fig('Budget', mb(ledger.budget_mb)));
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

function pressurePanel(host) {
  const gate = store.gate;
  const title = h('div', { class: 'plate-head' }, h('h2', null, 'Pressure'), h('span', { class: 'label' }, 'this machine'));
  const panel = (...body) => h('section', { class: 'plate' }, title, body);
  if (!gate) return panel(h('p', { class: 'muted' }, store.gateFailing || store.failing ? 'The gateway is not answering the pressure request.' : 'Reading pressure...'));
  const notes = [
    store.offline || store.gateOffline ? h('div', { class: 'note warn' }, 'Offline, last known pressure. Reconnect to read the current state.') : null,
    mediaFixture() ? h('div', { class: 'note' }, 'Fixture data. These readings are examples.') : null,
  ];
  if (!gate.enabled) return panel(notes, h('p', { class: 'muted' }, 'The load gate is disabled on this machine. Pressure readings are unavailable.'));
  const p = gate.pressure;
  if (!p) return panel(notes, h('p', { class: 'muted' }, 'This gateway does not report pressure.'));
  const status = h('div', { class: 'row', style: 'flex-wrap:wrap' },
    h('span', { class: 'chip ' + (p.active || p.over_budget ? 'warn' : 'ok') }, p.active ? 'Shedding' : p.over_budget ? (p.shedding_enabled ? 'Over budget' : 'Over budget, shedding off') : 'No pressure'),
    p.active ? h('span', null, 'Other programs are using video memory; Cogitator is shedding', p.since_secs != null ? ' for ' + dur(p.since_secs) + '.' : '.') : null);
  const s = gate.sample;
  const readable = s?.vram_total_mb > 0 && s.vram_free_mb != null && p.external_mb != null && p.budget_mb != null;
  const memory = [];
  if (readable) {
    const held = s.vram_cogitator_mb ?? p.loaded_mb;
    const parts = [
      { name: 'Other programs (external)', mb: p.external_mb, color: 'var(--muted)' },
      { name: s.vram_cogitator_mb == null ? 'Cogitator (estimated)' : 'Cogitator', mb: held, color: 'var(--brass)' },
      { name: 'Headroom reserve (target)', mb: gate.vram_headroom_mb, color: 'var(--seg4)' },
    ];
    let remaining = s.vram_total_mb;
    const bar = h('div', { class: 'segbar', role: 'img', 'aria-label': parts.map((part) => part.name + ': ' + mb(part.mb)).join(', ') + ', total: ' + mb(s.vram_total_mb) }, parts.map((part) => {
      const width = Math.min(Math.max(part.mb, 0), remaining);
      remaining -= width;
      return width > 0 ? h('i', { style: 'width:' + width / s.vram_total_mb * 100 + '%;background:' + part.color + ';flex:none;min-width:0', title: part.name + ': ' + mb(part.mb) }) : null;
    }));
    memory.push(bar, h('dl', { class: 'facts', style: 'grid-template-columns:minmax(0,1fr) auto' },
      h('dt', null, 'Video memory total'), h('dd', null, mb(s.vram_total_mb)),
      parts.map((part) => [h('dt', null, h('span', { style: 'color:' + part.color }, part.name)), h('dd', null, mb(part.mb))]),
      h('dt', null, 'Cogitator may use'), h('dd', null, mb(p.budget_mb)),
      h('dt', null, 'Loaded engine estimate'), h('dd', null, mb(p.loaded_mb))),
      h('p', { class: 'faint' }, 'The reserve is space kept free for other work. The bar shows as much of that target as currently fits. The budget is what Cogitator may use after other programs and the reserve.'));
    const holders = [...(gate.vram_holders || [])].sort((a, b) => b.mb - a.mb);
    memory.push(h('h3', null, 'Top video memory holders'), holders.length ? h('div', { class: 'legend' }, holders.map((holder) => h('div', { class: 'item' },
      h('span', { style: 'min-width:0;overflow-wrap:anywhere;flex:1' }, holder.name), h('span', { class: 'v' }, mb(holder.mb))))) : h('p', { class: 'muted' }, 'The sensors did not report program names.'));
  } else {
    memory.push(h('p', { class: 'muted' }, 'The sensors on this machine cannot read video memory. Memory totals and the pressure budget are unavailable.'));
  }
  const loaded = new Map(loadedModels(host.ledger).map((m) => [m.id, m]));
  for (const m of gate.loaded || []) loaded.set(m.id, m);
  const shedding = new Set(p.shedding || []);
  const draining = new Set(p.draining || []);
  const ids = new Set([...loaded.keys(), ...shedding, ...draining]);
  const engines = [...ids].map((id) => h('div', { class: 'item', style: 'flex-wrap:wrap' },
    h('span', { class: 'mono', style: 'min-width:0;overflow-wrap:anywhere;flex:1 1 160px' }, id),
    loaded.has(id) ? h('span', { class: 'chip quiet' }, 'loaded') : null,
    shedding.has(id) ? h('span', { class: 'chip warn' }, 'shedding') : null,
    draining.has(id) ? h('span', { class: 'chip warn', title: 'Cogitator is waiting for in-flight work to finish before unloading this engine.' }, 'draining') : null));
  return panel(h('div', { class: 'stack', style: 'gap:14px' }, notes, status, memory,
    h('h3', null, 'Engine pressure state'), engines.length ? h('div', { class: 'legend' }, engines) : h('p', { class: 'muted' }, 'No engines are loaded, shedding, or draining.')));
}

function leasePanel() {
  const status = store.leases;
  if (!status || (!status.leases.length && !status.restore.length)) return null;
  const rows = status.leases.map((lease) => {
    const asked = [lease.vram_mb ? mb(lease.vram_mb) + ' video memory' : null, lease.ram_mb ? mb(lease.ram_mb) + ' system memory' : null].filter(Boolean).join(', ');
    return h('div', { class: 'item', style: 'flex-wrap:wrap' },
      h('div', { style: 'min-width:0;flex:1 1 220px;overflow-wrap:anywhere' },
        h('b', null, lease.holder), lease.reason ? h('span', { class: 'muted' }, ' ' + lease.reason) : null,
        h('div', { class: 'faint' }, asked),
        lease.evicted.length ? h('div', { class: 'faint' }, 'Unloaded: ' + lease.evicted.join(', ')) : null),
      lease.granted ? null : h('span', { class: 'chip quiet' }, 'freeing memory'),
      lease.wanted_back ? h('span', { class: 'chip warn', title: lease.wanted_back }, 'wanted back') : null,
      h('span', { class: 'v' }, dur(lease.expires_in_secs) + ' left'),
      h('button', { type: 'button', title: 'Takes the memory back and loads the unloaded engines again.', onclick: async (e) => {
        e.target.disabled = true;
        try { await api('/api/v1/lease/' + encodeURIComponent(lease.id) + '/release', { method: 'POST' }); toast('Lease ended.'); } catch (ex) { toast(ex.message, true); }
        refresh();
      } }, 'End lease'));
  });
  return h('section', { class: 'plate' },
    h('div', { class: 'plate-head' }, h('h2', null, 'Memory leases'), status.set_aside_mb ? h('span', { class: 'label' }, mb(status.set_aside_mb) + ' set aside') : null),
    rows.length ? h('div', { class: 'legend' }, rows) : null,
    status.restore.length ? h('p', { class: 'muted' }, 'Waiting to load again: ' + status.restore.join(', ')) : null);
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
    const snapshot = () => JSON.stringify([store.hosts, store.installs, store.catalog, store.failing, this.showsPressure ? [store.gate, store.gateFailing, store.gateOffline, store.offline, store.leases] : null, this.showsActivity ? store.activity : null], (k, v) => (k === 'checked_secs_ago' || k === 'server_now_ms' || (!this.ticking && (k === 'idle_secs' || k === 'unloads_in_secs')) ? undefined : v));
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
  build() { this.pick = null; this.ticking = true; this.showsPressure = true; }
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
    if (host.self) parts.push(pressurePanel(host), leasePanel());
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
        h('td', { class: 'num' }, m.memory_mb ? mb(m.memory_mb) : 'CPU',
          m.memory_mb && l.budget_mb ? h('div', { class: 'faint', title: `This engine reserves ${mb(m.memory_mb)} of this machine's ${mb(l.budget_mb)} budget.` }, m.memory_mb > l.budget_mb ? 'over the budget' : Math.round(m.memory_mb * 100 / l.budget_mb) + '% of budget') : null),
        h('td', { class: 'num hide-sm' }, m.priority),
        h('td', { class: 'hide-sm' }, m.warm ? h('span', { class: 'chip ok', title: 'Cogitator loads this engine again whenever it is not loaded, so the first request after a gap is not slow.' }, 'kept warm') : ''),
        h('td', { class: 'num hide-sm' }, m.unloads_in_secs != null ? 'unloads in ' + dur(m.unloads_in_secs) : ''),
        h('td', { class: 'num hide-sm', title: m.last_served ? new Date(m.last_served * 1000).toLocaleString() : 'No request seen since tracking began' }, m.last_served ? servedAgo(m.last_served) : 'never seen'),
        h('td', { class: 'num' }, act));
    });
    return h('section', { class: 'plate' },
      h('div', { class: 'plate-head' }, h('h2', null, 'Engines'), h('span', { class: 'label' }, 'priority 0 is evicted last')),
      h('div', { class: 'scroll' }, h('table', null,
        h('thead', null, h('tr', null, h('th', null, 'Model'), h('th', null, 'State'), h('th', { class: 'num' }, 'Memory'), h('th', { class: 'num hide-sm' }, 'Priority'), h('th', { class: 'hide-sm' }, 'Warm'), h('th', { class: 'num hide-sm' }, 'Idle clock'), h('th', { class: 'num hide-sm' }, 'Last served'), h('th'))),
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

// ---- models: the catalog ----
class CabModels extends View {
  build() {
    this.cat = h('div');
    this.append(h('div', { class: 'stack' },
      h('div', { class: 'row', style: 'justify-content:space-between' },
        h('div', null, h('h1', null, 'Models'), h('p', { class: 'muted' }, 'Models this machine can install, each pinned to an exact commit with the publisher\'s file hashes.')),
        h('a', { class: 'btn primary', href: '#/discover' }, 'Find models')),
      this.cat));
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
const stamp = (ms) => new Date(ms).toLocaleDateString([], { month: 'short', day: 'numeric' }) + ' ' + clock(ms);
function ago(ms) {
  const s = Math.max(0, Math.round((Date.now() - store.skew - ms) / 1000));
  return s < 5 ? 'just now' : dur(s) + ' ago';
}
/** How long ago a Unix time in seconds was, in the largest whole unit; models sit unused for days, not minutes. */
function servedAgo(secs) {
  const d = Math.max(0, Date.now() / 1000 - store.skew / 1000 - secs);
  if (d < 90) return 'just now';
  if (d < 5400) return Math.round(d / 60) + 'm ago';
  if (d < 172800) return Math.round(d / 3600) + 'h ago';
  return Math.round(d / 86400) + 'd ago';
}
const ms = (n) => (n < 1000 ? n + ' ms' : (n / 1000).toFixed(1) + ' s');

/** The result of a request in one chip: ok, a fallback answered, the gateway turned it away, or it failed. */
function outcome(e) {
  const kind = { ok: 'ok', degraded: 'warn', refused: 'warn', failed: 'bad' }[e.outcome] || (e.status < 400 ? 'ok' : 'bad');
  const word = e.outcome === 'degraded' ? 'fallback answered' : e.outcome || (e.status < 400 ? 'ok' : 'failed');
  return h('span', { class: 'chip ' + kind, title: 'HTTP ' + e.status }, word, e.status >= 400 ? ' ' + (e.error || e.status) : null);
}

/** Everything the log knows about one request, for the expandable line under it. */
function requestFacts(e) {
  const fact = (label, value) => (value === null || value === undefined || value === '' ? null : h('div', { class: 'item' }, h('span', { class: 'label' }, label), h('span', { class: 'v' }, String(value))));
  const answered = e.host && e.model ? `${e.model} on ${e.host}` + (e.position ? `, link ${e.position} of ${e.of}` : '') : 'nothing answered';
  return h('div', { class: 'legend' },
    fact('Time', stamp(e.at_ms)), fact('Who', e.caller + ' (' + e.class + ' class)'), fact('Orchestrator', e.via_augur ? 'yes' : 'no'),
    fact('Sent by', e.source), fact('Forwarded by', e.forwarded_by), fact('Activity', e.activity + (e.stream ? ', streamed' : '') + (e.structured ? ', structured output' : '')),
    fact('Path', '/v1/' + e.kind), fact('Asked for', e.asked), fact('Answered by', answered), fact('Request size', bytes(e.bytes)),
    fact('HTTP status', e.status), fact('Gateway reason', e.error), fact('Engine said', e.detail), fact('Time to first byte', ms(e.ms)),
    ...(e.tried || []).map((t, i) => fact(i ? '' : 'Passed over', t)));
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
    const models = (a.models || []).map((m) => h('tr', null,
      h('td', null, m.name),
      h('td', { class: 'num' }, m.total), h('td', { class: 'num' }, m.share_pct + '%'),
      h('td', { class: 'num' }, m.p50_ms == null ? '-' : ms(m.p50_ms)), h('td', { class: 'num hide-sm' }, m.p95_ms == null ? '-' : ms(m.p95_ms)),
      h('td', { class: 'num hide-sm' }, m.woke ? `${m.woke}${m.wake_ms == null ? '' : ', ' + ms(m.wake_ms)}` : '-'),
      h('td', { class: 'num' }, m.errors ? h('span', { class: 'chip bad' }, m.errors) : '-'), h('td', { class: 'num hide-sm' }, ago(m.last_ms))));
    const wakes = a.wakes.map((w) => h('tr', null,
      h('td', { class: 'mono' }, clock(w.at_ms)), h('td', null, w.caller), h('td', null, w.model, w.asked !== w.model ? h('span', { class: 'faint' }, ' (asked for ' + w.asked + ')') : null),
      h('td', { class: 'num' }, ms(w.ms))));
    const recent = a.recent.map((e) => h('tr', null,
      h('td', { class: 'mono' }, clock(e.at_ms)),
      h('td', null, e.caller, e.low ? h('span', { class: 'chip quiet', style: 'margin-left:8px' }, 'low') : null,
        e.via_augur ? h('span', { class: 'chip quiet', style: 'margin-left:8px' }, 'orchestrator') : null,
        e.source && !e.via_augur ? h('div', { class: 'faint' }, e.source) : null),
      h('td', { class: 'hide-sm' }, e.activity || e.kind, e.structured ? h('span', { class: 'chip quiet', style: 'margin-left:8px' }, 'schema') : null),
      h('td', null, e.asked || '-', e.model ? h('span', { class: 'faint' }, ' -> ' + e.model + (e.host ? ' on ' + e.host : '')) : null),
      h('td', null, outcome(e), e.woke ? h('span', { class: 'chip quiet' }, 'woke it') : null,
        h('details', null, h('summary', { class: 'faint' }, 'details'), requestFacts(e))),
      h('td', { class: 'num' }, ms(e.ms))));
    const failures = (a.failures || []).map((f) => h('tr', null,
      h('td', { class: 'num' }, h('span', { class: 'chip bad' }, f.count)),
      h('td', null, f.sample.asked || '-', h('span', { class: 'faint' }, ' ' + f.sample.status + (f.sample.error ? ' ' + f.sample.error : ''))),
      h('td', null, (f.sample.tried && f.sample.tried[0]) || f.sample.detail || 'no reason recorded'),
      h('td', { class: 'hide-sm' }, f.callers.join(', ')),
      h('td', { class: 'num hide-sm' }, ago(f.last_ms))));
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
        h('div', { class: 'plate-head' }, h('h2', null, 'Models'), h('span', { class: 'label' }, 'who carries the work, most requests first')),
        table([th('Model'), th('Requests', 'num'), th('Share', 'num'), th('Median', 'num'), th('Slowest 1 in 20', 'num hide-sm'), th('Woke, median', 'num hide-sm'), th('Failed', 'num'), th('Last', 'num hide-sm')], models, 'No request has been answered by a model yet.')),
      h('section', { class: 'plate' },
        h('div', { class: 'plate-head' }, h('h2', null, 'What keeps failing'), h('span', { class: 'label' }, 'failures grouped by cause, most first')),
        table([th('Count', 'num'), th('Asked for'), th('Why'), th('Keys', 'hide-sm'), th('Last', 'num hide-sm')], failures, 'Nothing has failed since the record began.')),
      h('section', { class: 'plate' },
        h('div', { class: 'plate-head' }, h('h2', null, 'Wake-ups'), h('span', { class: 'label' }, 'requests that started an engine')),
        table([th('When'), th('Key'), th('Engine'), th('Took', 'num')], wakes, 'No request has had to start an engine since the record began.')),
      h('section', { class: 'plate' },
        h('div', { class: 'plate-head' }, h('h2', null, 'Recent requests'), h('span', { class: 'label' }, 'newest 100 first, open details for the rest')),
        table([th('When'), th('Who'), th('Activity', 'hide-sm'), th('Asked for'), th('Outcome'), th('To first byte', 'num')], recent, 'Nothing has been asked yet.'))));
  }
}
customElements.define('cab-activity', CabActivity);
