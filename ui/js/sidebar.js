// Mailboxes and the status line.
import { $, h, attempt } from './api.js';
import { icon } from './icons.js';
import { S, samePlace, folder } from './state.js';
import { accountTree, withoutClosed, sumRole } from './lib/tree.js';
import { count, esc } from './lib/format.js';

const box = $('#folders');
const status = $('#status');
let go = () => {};
let menu = () => {};
let drop = () => {};
let settings = () => {};
export const listen = (l) => { go = l.go; menu = l.menu; drop = l.drop; settings = l.settings; };

const closed = new Set(JSON.parse(localStorage.getItem('closed') || '[]'));
let last = '';

function item({ title, ic, n, place, depth = 0, twist, off, role }) {
  const on = place && samePlace(place, S.place);
  const tw = twist === undefined ? '<span class="tw"></span>'
    : `<span class="tw${closed.has(twist) ? '' : ' open'}" data-twist="${esc(twist)}">${icon('chevron', 11)}</span>`;
  return `<div class="fo${on ? ' on' : ''}${off ? ' off' : ''}" style="--d:${depth}" data-place="${place ? esc(JSON.stringify(place)) : ''}" data-role="${role || ''}" title="${esc(title)}">${tw}${icon(ic, 16)}<span class="t">${esc(title)}</span>${n ? `<span class="n">${count(n)}</span>` : ''}</div>`;
}

const ICONS = { inbox: 'inbox', drafts: 'drafts', sent: 'sent', archive: 'archive', junk: 'junk', trash: 'trash' };

export function draw() {
  const many = S.accounts.length > 1;
  const out = [];
  if (S.accounts.length) {
    out.push('<div class="sec"><span>Favourites</span></div>');
    out.push(item({ title: many ? 'All Inboxes' : 'Inbox', ic: 'inbox', n: sumRole(S.folders, 'inbox', 'unread'), place: { role: 'inbox' }, twist: many ? 'all' : undefined }));
    if (many && !closed.has('all')) {
      for (const a of S.accounts) {
        const f = S.folders.find((x) => x.accountId === a.id && x.role === 'inbox');
        if (f) out.push(item({ title: a.label, ic: 'inbox', n: f.unread, place: { folder: f.id }, depth: 1 }));
      }
    }
    out.push(item({ title: 'Flagged', ic: 'flag', n: S.flagged, place: { flagged: true } }));
    out.push(item({ title: 'Drafts', ic: 'drafts', n: sumRole(S.folders, 'drafts', 'total'), place: { role: 'drafts' } }));
    out.push(item({ title: 'Sent', ic: 'sent', place: { role: 'sent' } }));
    if (S.outbox.length) out.push(item({ title: 'Outbox', ic: 'outbox', n: S.outbox.length, place: { outbox: true } }));
  }
  for (const a of S.accounts) {
    const st = S.statuses[a.id] || {};
    const bad = st.state === 'auth' || st.state === 'offline';
    out.push(`<div class="sec" title="${esc(st.message || a.email)}"><span>${esc(a.label)}</span>${bad ? icon(st.state === 'auth' ? 'alert' : 'cloudoff', 13) : ''}</div>`);
    const tree = accountTree(S.folders.filter((f) => f.accountId === a.id));
    const mine = new Set([...closed].filter((k) => k.startsWith(`${a.id}:`)).map((k) => k.slice(`${a.id}:`.length)));
    for (const n of withoutClosed(tree, mine)) {
      out.push(item({
        title: n.title,
        ic: ICONS[n.role] || 'folder',
        n: n.role === 'drafts' ? n.total : ['sent', 'trash', 'archive'].includes(n.role) ? 0 : n.unread,
        place: n.selectable ? { folder: n.id } : null,
        depth: n.depth,
        off: !n.selectable,
        twist: n.children ? `${a.id}:${n.path}` : undefined,
        role: n.role,
      }));
    }
  }
  const html = out.join('');
  // Comparing text is far cheaper than laying out the sidebar again.
  if (html !== last) { box.innerHTML = html; last = html; }
}

export function drawStatus() {
  const list = Object.entries(S.statuses).filter(([id]) => S.accounts.some((a) => a.id === Number(id)));
  const find = (s) => list.find(([, v]) => v.state === s);
  let text = '';
  let kind = '';
  const auth = find('auth');
  const busy = list.find(([, v]) => v.state === 'syncing' && v.total) || find('connecting') || find('syncing');
  const off = find('offline');
  if (auth) { text = 'Password needed'; kind = 'alert'; } else if (busy) {
    const v = busy[1];
    text = v.state === 'connecting' ? 'Connecting…' : v.total ? `Downloading ${count(v.done)} of ${count(v.total)}` : 'Checking for mail…';
    kind = 'spin';
  } else if (off) { text = 'Offline'; kind = 'cloudoff'; } else if (S.outbox.some((o) => o.state !== 'failed')) { text = 'Sending…'; kind = 'spin'; } else if (list.length) text = 'Up to date';
  const tip = (auth || off)?.[1].message || '';
  status.replaceChildren(
    ...(kind === 'spin' ? [h('div.spin')] : kind ? [h('span.warn', { html: icon(kind, 15) })] : []),
    h('span.s', { title: tip, onclick: () => auth && settings(Number(auth[0])) }, text),
    h('button.tool', { title: 'Settings (Ctrl+,)', html: icon('settings', 16), onclick: () => settings() }),
  );
}

const save = () => localStorage.setItem('closed', JSON.stringify([...closed]));
const placeOf = (e) => { const el = e.target.closest?.('.fo'); return { el, place: el?.dataset.place ? JSON.parse(el.dataset.place) : null }; };

box.addEventListener('mousedown', (e) => {
  if (e.button !== 0) return;
  const tw = e.target.closest('[data-twist]')?.dataset.twist;
  const { el, place } = placeOf(e);
  if (tw !== undefined || (el && !place)) {
    const key = tw ?? el.querySelector('[data-twist]')?.dataset.twist;
    if (!key) return;
    if (!closed.delete(key)) closed.add(key);
    save();
    draw();
  } else if (place) {
    e.preventDefault();
    go(place);
  }
});
box.addEventListener('contextmenu', (e) => {
  e.preventDefault();
  const { place } = placeOf(e);
  const f = place && folder(place.folder);
  if (!f) return;
  const items = [{ title: 'Mark All as Read', icon: 'read', off: !f.unread, run: () => menu('read', f) }];
  if (['trash', 'junk'].includes(f.role)) items.push('-', { title: `Erase All in ${f.role === 'trash' ? 'Trash' : 'Junk'}…`, icon: 'trash', off: !f.total, run: () => menu('empty', f) });
  import('./menu.js').then((m) => m.openMenu(items, e.clientX, e.clientY));
});

let over = null;
const light = (el) => { if (over !== el) { over?.classList.remove('drop'); over = el; over?.classList.add('drop'); } };
box.addEventListener('dragover', (e) => {
  const { el, place } = placeOf(e);
  const ok = place?.folder && e.dataTransfer.types.includes('text/x-mail');
  light(ok ? el : null);
  if (ok) { e.preventDefault(); e.dataTransfer.dropEffect = 'move'; }
});
box.addEventListener('dragleave', (e) => { if (!box.contains(e.relatedTarget)) light(null); });
box.addEventListener('drop', (e) => {
  e.preventDefault();
  light(null);
  const { place } = placeOf(e);
  const data = e.dataTransfer.getData('text/x-mail');
  if (place?.folder && data) drop(JSON.parse(data), place.folder);
});
export const syncNow = () => attempt('sync_now');
