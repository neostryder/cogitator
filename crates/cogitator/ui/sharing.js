// The Sharing page: who may use this machine's models, what each person may use, their devices, one-time invites,
// and the requests that wait for the owner. Every word the page shows lives in T so it can be reviewed in one place.

import { h, api, toast, mediaFixture } from '/ui/cabinet.js';

const T = {
  title: 'Sharing',
  intro: 'Invite people to use chosen roles and models on this machine. Each device gets its own key, and you can revoke a device or remove a person at any time.',
  invite: 'Invite someone',
  waitingTitle: 'Waiting for you',
  waitingNone: 'No requests are waiting for you.',
  peopleTitle: 'People',
  peopleNone: 'No one has access yet. Invite someone to share your models.',
  loadFailed: 'Could not load sharing: ',
  inviteTitle: 'New invite',
  inviteHelp: 'This code works once and expires in 24 hours. Copy it now, because it is not shown again.',
  personLabel: 'Person',
  personHelp: 'A new name creates a person. An existing name adds a device for that person.',
  grantsLabel: 'What they may use',
  grantsNone: 'No roles or models are available to share yet.',
  create: 'Create invite',
  cancel: 'Cancel',
  codeLabel: 'Invite code',
  commandLabel: 'They run this',
  copy: 'Copy',
  copied: 'Copied.',
  copyFailed: 'Could not copy. Select the text and copy it by hand.',
  done: 'Done',
  devices: 'Devices',
  devicesNone: 'No device has joined yet.',
  neverSeen: 'never used',
  revoked: 'revoked',
  revokeDevice: 'Revoke device',
  revokeDeviceAsk: 'Revoke this device? Its key stops working at once.',
  removePerson: 'Remove person',
  removePersonAsk: 'Remove this person and revoke all their devices? This cannot be undone.',
  inviteDevice: 'Add a device',
  editAccess: 'Edit access',
  saveAccess: 'Save access',
  usage: 'Uses in the last 24 hours / 7 days',
  deviceCount: (n) => n + (n === 1 ? ' device' : ' devices'),
  inviteNoAddress: 'Could not create the invite because this machine has no public address. Set public_base_url in its config, then try again.',
  accessSaved: 'Access saved.',
  deviceRevoked: 'Device revoked.',
  personRemoved: 'Person removed.',
  approve: 'Approve',
  deny: 'Deny',
  denyNote: 'Note to them (optional)',
  approveClass: 'Priority',
  approveGrant: 'Grant',
  approved: 'Approved.',
  denied: 'Denied.',
  asked: 'asked for',
  classLow: 'low: runs only when the machine is free',
  classNormal: 'normal: shares the machine fairly',
  roleKind: 'role',
  modelKind: 'model',
  rolesGroup: 'Roles',
  modelsGroup: 'Models',
  pickOne: 'Choose one',
};

const CLASSES = [['low', T.classLow], ['normal', T.classNormal]];

function relTime(secs) {
  if (!secs) return T.neverSeen;
  const d = Math.max(0, Date.now() / 1000 - secs);
  if (d < 90) return 'just now';
  if (d < 5400) return Math.round(d / 60) + ' minutes ago';
  if (d < 129600) return Math.round(d / 3600) + ' hours ago';
  return Math.round(d / 86400) + ' days ago';
}

function when(secs) {
  return secs ? new Date(secs * 1000).toLocaleString() : '';
}

async function copy(text) {
  try { await navigator.clipboard.writeText(text); toast(T.copied); } catch (e) { toast(T.copyFailed, true); }
}

const FIXTURE = {
  shares: {
    shares: [
      { id: 'p1', name: 'guest', devices: [{ id: 'd1', name: 'guest-laptop', created: 1790000000, last_seen: Date.now() / 1000 - 600, revoked: false }, { id: 'd2', name: 'old-box', created: 1780000000, last_seen: null, revoked: true }], grants: [{ id: 'summarize', kind: 'role', class: 'low' }, { id: 'gemma-4-12b', kind: 'model', class: 'normal' }], usage: [{ id: 'summarize', kind: 'role', last_24h: 42, last_7d: 310 }, { id: 'gemma-4-12b', kind: 'model', last_24h: 3, last_7d: 19 }] },
      { id: 'p2', name: 'jack', devices: [], grants: [{ id: 'describe', kind: 'role', class: 'low' }], usage: [{ id: 'describe', kind: 'role', last_24h: 0, last_7d: 0 }] },
    ],
    grantable: { roles: ['describe', 'summarize', 'embed'], models: ['gemma-4-12b', 'qwen3.5-9b'] },
  },
  requests: { requests: [{ id: 'r1', person_id: 'p1', person: 'guest', want: 'qwen3.5-9b', note: 'For the long-context tests.', state: 'pending', owner_note: null, grant: null, created: Date.now() / 1000 - 3600, decided_at: null }] },
};

async function call(path, opts) {
  if (mediaFixture()) {
    if (path === '/api/v1/shares') return FIXTURE.shares;
    if (path === '/api/v1/shares/requests') return FIXTURE.requests;
    if (opts?.method === 'POST' && path === '/api/v1/shares/invites') return { code: 'cgs1.EXAMPLE.EXAMPLE', expires_at: Date.now() / 1000 + 86400 };
    return null;
  }
  return api(path, opts);
}

/** A checklist of roles and models with a priority for each ticked one; `value()` gives the grant list. */
function grantPicker(grantable, current) {
  const have = new Map((current || []).map((g) => [g.kind + ':' + g.id, g.class]));
  const rows = [];
  const group = (label, ids, kind) => {
    if (!ids.length) return null;
    return h('fieldset', { class: 'grant-group' },
      h('legend', { class: 'label' }, label),
      ids.map((id) => {
        const key = kind + ':' + id;
        const box = h('input', { type: 'checkbox', id: 'g-' + key, style: 'width:auto;min-height:0' });
        box.checked = have.has(key);
        const cls = h('select', { 'aria-label': T.approveClass + ' ' + id }, CLASSES.map(([v, text]) => h('option', { value: v, selected: (have.get(key) || 'low') === v }, text)));
        rows.push({ id, kind, box, cls });
        return h('div', { class: 'row tight' }, h('label', { class: 'row tight', for: box.id }, box, h('span', { class: 'mono' }, id)), cls);
      }));
  };
  const el = h('div', { class: 'stack tight' }, group(T.rolesGroup, grantable.roles, 'role'), group(T.modelsGroup, grantable.models, 'model'));
  if (!rows.length) el.append(h('p', { class: 'muted' }, T.grantsNone));
  return { el, value: () => rows.filter((r) => r.box.checked).map((r) => ({ id: r.id, kind: r.kind, class: r.cls.value })) };
}

class CabSharing extends HTMLElement {
  connectedCallback() {
    this.data = null;
    this.requests = [];
    this.error = '';
    this.panel = null; // the open invite panel, kept across refreshes
    this.editing = new Set();
    this.load();
    this.timer = setInterval(() => this.load(true), 15000);
  }
  disconnectedCallback() { clearInterval(this.timer); }

  async load(quiet) {
    // Never redraw under a field the owner is typing in.
    const a = document.activeElement;
    if (quiet && a && a !== this && this.contains(a) && a.matches('input, select, textarea')) return;
    try {
      const [shares, requests] = await Promise.all([call('/api/v1/shares', { quietAuth: true }), call('/api/v1/shares/requests', { quietAuth: true })]);
      this.data = shares;
      this.requests = requests?.requests || [];
      this.error = '';
    } catch (e) {
      this.error = e.message;
    }
    this.draw();
  }

  act(path, opts, done) {
    return async (e) => {
      const btn = e?.target?.closest?.('button');
      if (btn) btn.disabled = true;
      try { await call(path, opts); if (done) toast(done); await this.load(); } catch (ex) { toast(ex.message, true); if (btn) btn.disabled = false; }
    };
  }

  draw() {
    if (this.error && !this.data) return this.replaceChildren(h('div', { class: 'note bad' }, T.loadFailed + this.error));
    if (!this.data) return this.replaceChildren(h('div', { class: 'empty' }, '...'));
    const pending = this.requests.filter((r) => r.state === 'pending');
    this.replaceChildren(h('div', { class: 'stack' },
      h('div', { class: 'plate-head' }, h('div', null, h('h1', null, T.title), h('p', { class: 'muted' }, T.intro)), h('button', { class: 'primary', type: 'button', onclick: () => this.openInvite('') }, T.invite)),
      this.error ? h('div', { class: 'note warn' }, T.loadFailed + this.error) : null,
      this.panel ? this.panelEl() : null,
      h('section', { class: 'stack tight' }, h('h2', null, T.waitingTitle),
        pending.length ? pending.map((r) => this.requestEl(r)) : h('p', { class: 'muted' }, T.waitingNone)),
      h('section', { class: 'stack tight' }, h('h2', null, T.peopleTitle),
        this.data.shares.length ? h('div', { class: 'grid' }, this.data.shares.map((p) => this.personEl(p))) : h('div', { class: 'empty plate' }, T.peopleNone))));
  }

  // ---- invite ----
  openInvite(person) {
    this.panel = { person, issued: null };
    this.draw();
    this.querySelector('#invite-person')?.focus();
  }

  panelEl() {
    const panel = this.panel;
    if (panel.issued) {
      const command = 'augur share join ' + panel.issued.code;
      return h('section', { class: 'plate stack tight' },
        h('div', { class: 'plate-head' }, h('h2', null, T.inviteTitle), h('span', { class: 'chip warn' }, 'expires ' + when(panel.issued.expires_at))),
        h('p', { class: 'muted' }, T.inviteHelp),
        h('div', { class: 'field' }, h('span', { class: 'label' }, T.codeLabel), h('div', { class: 'mono wrap', style: 'overflow-wrap:anywhere' }, panel.issued.code)),
        h('div', { class: 'field' }, h('span', { class: 'label' }, T.commandLabel), h('div', { class: 'mono wrap', style: 'overflow-wrap:anywhere' }, command)),
        h('div', { class: 'row' }, h('button', { class: 'primary', type: 'button', onclick: () => copy(command) }, T.copy), h('button', { type: 'button', onclick: () => { this.panel = null; this.draw(); } }, T.done)));
    }
    const existing = this.data.shares.find((p) => p.name === panel.person);
    const name = h('input', { id: 'invite-person', type: 'text', autocomplete: 'off', maxlength: '64', value: panel.person, list: 'people-list', required: true, 'aria-label': T.personLabel });
    const people = h('datalist', { id: 'people-list' }, this.data.shares.map((p) => h('option', { value: p.name })));
    const picker = grantPicker(this.data.grantable, []);
    const err = h('div', { class: 'note bad', hidden: true });
    const body = h('div', { class: 'stack tight' }, picker.el);
    const sync = () => { panel.person = name.value.trim(); body.hidden = this.data.shares.some((p) => p.name === panel.person); };
    name.addEventListener('input', sync);
    const submit = async (e) => {
      e.preventDefault();
      err.hidden = true;
      const person = name.value.trim();
      const known = this.data.shares.some((p) => p.name === person);
      const grants = known ? [] : picker.value();
      if (!known && !grants.length) { err.textContent = T.grantsLabel + ': ' + T.pickOne + '.'; err.hidden = false; return; }
      try {
        panel.issued = await call('/api/v1/shares/invites', { method: 'POST', body: { person, grants } });
        this.draw();
      } catch (ex) { err.textContent = ex.code === 'invalid_share_input' ? T.inviteNoAddress : ex.message; err.hidden = false; }
    };
    const form = h('form', { class: 'plate stack tight', onsubmit: submit },
      h('div', { class: 'plate-head' }, h('h2', null, T.inviteTitle)),
      h('label', { class: 'field' }, h('span', { class: 'label' }, T.personLabel), name, people, h('span', { class: 'faint' }, T.personHelp)),
      h('div', { class: 'field' }, h('span', { class: 'label' }, T.grantsLabel), body),
      err,
      h('div', { class: 'row' }, h('button', { class: 'primary', type: 'submit' }, T.create), h('button', { type: 'button', onclick: () => { this.panel = null; this.draw(); } }, T.cancel)));
    if (existing) body.hidden = true;
    return form;
  }

  // ---- requests ----
  requestEl(r) {
    const grantable = this.data.grantable;
    const all = [...grantable.roles.map((id) => ['role', id]), ...grantable.models.map((id) => ['model', id])];
    const match = all.find(([, id]) => id === r.want);
    const pick = h('select', { 'aria-label': T.approveGrant }, !match ? h('option', { value: '' }, T.pickOne) : null, all.map(([kind, id]) => h('option', { value: kind + ':' + id, selected: match && match[1] === id }, id + ' (' + kind + ')')));
    const cls = h('select', { 'aria-label': T.approveClass }, CLASSES.map(([v, text]) => h('option', { value: v }, text)));
    const note = h('input', { type: 'text', maxlength: '200', placeholder: T.denyNote, 'aria-label': T.denyNote });
    const approve = (e) => {
      if (!pick.value) { toast(T.pickOne, true); return; }
      const [kind, id] = pick.value.split(':');
      return this.act('/api/v1/shares/requests/' + r.id + '/approve', { method: 'POST', body: { class: cls.value, grant: { id, kind, class: cls.value } } }, T.approved)(e);
    };
    return h('section', { class: 'plate stack tight' },
      h('div', { class: 'plate-head' }, h('span', null, h('strong', null, r.person || r.person_id), ' ' + T.asked + ' ', h('span', { class: 'mono' }, r.want)), h('span', { class: 'chip warn' }, relTime(r.created))),
      r.note ? h('div', { class: 'note' }, r.note) : null,
      h('div', { class: 'row tight' }, pick, cls),
      h('div', { class: 'row tight' }, h('button', { class: 'primary', type: 'button', onclick: approve }, T.approve), note,
        h('button', { class: 'danger', type: 'button', onclick: (e) => this.act('/api/v1/shares/requests/' + r.id + '/deny', { method: 'POST', body: { note: note.value.trim() || null } }, T.denied)(e) }, T.deny)));
  }

  // ---- a person ----
  personEl(p) {
    const usage = new Map((p.usage || []).map((u) => [u.kind + ':' + u.id, u]));
    const editing = this.editing.has(p.id);
    const devices = p.devices.length
      ? h('ul', { class: 'steps', style: 'list-style:none;padding:0' }, p.devices.map((d) => h('li', { class: 'row tight' },
        h('span', { class: 'mono' }, d.name), d.revoked ? h('span', { class: 'chip quiet' }, T.revoked) : h('span', { class: 'chip ok' }, relTime(d.last_seen)),
        d.revoked ? null : h('button', { class: 'danger', type: 'button', onclick: (e) => confirm(T.revokeDeviceAsk) && this.act('/api/v1/shares/' + encodeURIComponent(p.id) + '/devices/' + encodeURIComponent(d.id), { method: 'DELETE' }, T.deviceRevoked)(e) }, T.revokeDevice))))
      : h('p', { class: 'muted' }, T.devicesNone);
    let accessEl;
    if (editing) {
      const picker = grantPicker(this.data.grantable, p.grants);
      accessEl = h('div', { class: 'stack tight' }, picker.el, h('div', { class: 'row' },
        h('button', { class: 'primary', type: 'button', onclick: (e) => { const grants = picker.value(); if (!grants.length) { toast(T.pickOne, true); return; } this.editing.delete(p.id); return this.act('/api/v1/shares/' + encodeURIComponent(p.id) + '/grants', { method: 'PUT', body: { grants } }, T.accessSaved)(e); } }, T.saveAccess),
        h('button', { type: 'button', onclick: () => { this.editing.delete(p.id); this.draw(); } }, T.cancel)));
    } else {
      accessEl = h('div', { class: 'stack tight' },
        h('div', { class: 'row tight' }, p.grants.map((g) => {
          const u = usage.get(g.kind + ':' + g.id);
          return h('span', { class: 'chip quiet', title: T.usage + ': ' + (u ? u.last_24h + ' / ' + u.last_7d : '0 / 0') }, g.id + ' (' + g.class + ')' + (u ? ' ' + u.last_24h + ' / ' + u.last_7d : ''));
        })),
        h('div', { class: 'row tight' }, h('button', { type: 'button', onclick: () => { this.editing.add(p.id); this.draw(); } }, T.editAccess),
          h('button', { type: 'button', onclick: () => this.openInvite(p.name) }, T.inviteDevice),
          h('button', { class: 'danger', type: 'button', onclick: (e) => confirm(T.removePersonAsk) && this.act('/api/v1/shares/' + encodeURIComponent(p.id), { method: 'DELETE' }, T.personRemoved)(e) }, T.removePerson)));
    }
    return h('section', { class: 'plate stack tight' },
      h('div', { class: 'plate-head' }, h('h2', null, p.name), h('span', { class: 'label' }, T.deviceCount(p.devices.filter((d) => !d.revoked).length))),
      accessEl,
      h('div', { class: 'stack tight' }, h('span', { class: 'label' }, T.devices), devices));
  }
}
customElements.define('cab-sharing', CabSharing);
