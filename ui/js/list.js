// The message list. Only visible rows exist in the page, and data is fetched in pages,
// so a mailbox with a million messages scrolls like one with ten.
import { $, h, call, fail } from './api.js';
import { icon } from './icons.js';
import { S, placeTitle, placeRole } from './state.js';
import { listDate, longDate, plural, count, esc } from './lib/format.js';
import { PAGE, visibleRange, pagesFor, scrollFor } from './lib/vlist.js';
import { Selection } from './lib/selection.js';

const box = $('#rows');
const canvas = $('#canvas');
export const sel = new Selection();

let total = 0;
let unread = 0;
let pages = new Map(); // page number -> rows
let drawn = new Map(); // index -> {el, html}
let version = 0; // answers to older questions are ignored
let wantedRow = null; // select this position after the next load
let rowHeight = 71;
let listeners = { select() {}, open() {}, menu() {} };

export const filter = { unread: false, flagged: false, attachments: false };
export const search = { text: '', everywhere: false };

export const listen = (l) => { listeners = { ...listeners, ...l }; };
export const rowAt = (i) => pages.get(Math.floor(i / PAGE))?.[i % PAGE];
export const threaded = () => S.general.conversations && !S.place.outbox;
export const focusList = () => box.focus({ preventScroll: true });
export const getTotal = () => total;

export function view() {
  const q = search.text.trim();
  const scope = q && search.everywhere ? {} : S.place;
  return {
    folder: scope.folder ?? null,
    role: scope.role ?? null,
    flagged: !!scope.flagged,
    query: q,
    onlyUnread: filter.unread,
    onlyFlagged: filter.flagged,
    onlyAttachments: filter.attachments,
    threaded: threaded(),
  };
}

export function applyDensity() {
  const lines = S.general.previewLines;
  rowHeight = 54 + lines * 17 - (lines ? 0 : 2);
  document.documentElement.style.setProperty('--row', `${rowHeight}px`);
  document.documentElement.style.setProperty('--lines', lines);
}

/** Shows another mailbox or search: from the top, with nothing selected. */
export function open() {
  version++;
  pages.clear();
  sel.clear();
  listeners.select();
  box.scrollTop = 0;
  return load(true);
}

/** Reloads what is visible, keeping position and selection. */
export const refresh = () => load(false);

/** After an action removed the selected rows, the row that moves up takes over. */
export function selectNextAfterRemoval() {
  const at = [...sel.rows.keys()].map(indexOf).filter((i) => i >= 0);
  wantedRow = at.length ? Math.min(...at) : sel.focus;
}

function indexOf(key) {
  for (const [p, rows] of pages) {
    const i = rows.findIndex((r) => r.key === key);
    if (i >= 0) return p * PAGE + i;
  }
  return -1;
}

async function load(fresh) {
  const v = ++version;
  if (S.place.outbox) {
    setData(S.outbox.map(outboxRow), S.outbox.length, 0, new Map([[0, S.outbox.map(outboxRow)]]));
    return;
  }
  const r = visibleRange(box.scrollTop, box.clientHeight, rowHeight, fresh ? PAGE : Math.max(total, 1));
  let need = pagesFor(r.start, r.end);
  try {
    const got = new Map();
    const first = need[0] || 0;
    const n = (need[need.length - 1] || 0) - first + 1;
    const page = await call('list', { view: view(), offset: first * PAGE, limit: n * PAGE });
    if (v !== version) return;
    for (let i = 0; i < n; i++) got.set(first + i, page.rows.slice(i * PAGE, (i + 1) * PAGE));
    setData(page.rows, page.total, page.unread, got);
  } catch (e) {
    if (v === version) fail(e);
  }
}

function setData(rows, t, u, got) {
  total = t;
  unread = u;
  pages = got;
  const before = sel.ids().join();
  const entries = [];
  for (const [p, list] of pages) list.forEach((row, i) => entries.push([p * PAGE + i, row]));
  sel.update(entries);
  canvas.style.height = `${total * rowHeight + 8}px`;
  if (wantedRow !== null) {
    const i = Math.min(wantedRow, total - 1);
    wantedRow = null;
    const row = i >= 0 && rowAt(i);
    if (row) sel.only(i, row);
    else sel.clear();
    if (row) reveal(i);
  }
  draw();
  header();
  if (sel.ids().join() !== before) listeners.select();
}

/** Fetches pages that scrolling has uncovered. */
async function fill() {
  const v = version;
  const r = visibleRange(box.scrollTop, box.clientHeight, rowHeight, total);
  const missing = pagesFor(r.start, r.end).filter((p) => !pages.has(p));
  if (!missing.length || S.place.outbox) return;
  for (const p of missing) pages.set(p, []);
  await Promise.all(missing.map(async (p) => {
    try {
      const page = await call('list', { view: view(), offset: p * PAGE, limit: PAGE });
      if (v === version) pages.set(p, page.rows);
    } catch (e) {
      pages.delete(p);
    }
  }));
  if (v === version) draw();
}

export function header() {
  const q = search.text.trim();
  $('#title').textContent = q ? 'Search Results' : placeTitle();
  const parts = [];
  if (S.place.outbox) parts.push(plural(total, 'message'));
  else if (q || Object.values(filter).some(Boolean)) parts.push(`${plural(total, threaded() ? 'conversation' : 'message')} found`);
  else {
    parts.push(plural(total, threaded() ? 'conversation' : 'message'));
    if (unread && !['sent', 'drafts'].includes(placeRole())) parts.push(`${count(unread)} unread`);
  }
  $('#subtitle').textContent = parts.join(', ');
  let e = $('.empty', $('#rows'));
  if (total === 0) {
    const syncing = Object.values(S.statuses).some((s) => s.state === 'syncing' || s.state === 'connecting');
    const text = q ? 'No Results' : Object.values(filter).some(Boolean) ? 'No Matching Messages' : syncing && !S.place.outbox ? 'Checking for Mail…' : 'No Messages';
    if (!e) { e = h('div.empty'); box.append(e); }
    e.textContent = S.accounts.length ? text : '';
  } else if (e) e.remove();
}

function outboxRow(o) {
  const state = { queued: o.attempts ? 'Waiting to try again' : 'Sending soon…', sending: 'Sending…', failed: 'Could not be sent' }[o.state];
  return {
    key: -o.id, ids: [], outbox: o, senders: o.recipients.join(', '), subject: o.subject, preview: o.error ? `${state}. ${o.error}` : state,
    date: o.sendAt, unread: o.state === 'failed', flagged: false, answered: false, hasAttachments: o.draft.files.length > 0, count: 1,
  };
}

function rowHtml(r) {
  const from = r.senders || (['drafts', 'sent'].includes(placeRole()) ? '(No Recipients)' : '(Unknown Sender)');
  return `${r.unread ? '<i class="dot"></i>' : ''}${r.answered ? `<span class="ans">${icon('reply', 12)}</span>` : ''}
<div class="l1"><span class="from">${esc(from)}</span>${r.hasAttachments ? icon('clip', 13) : ''}<span class="date" title="${esc(longDate(r.date))}">${esc(listDate(r.date))}</span></div>
<div class="l2"><span class="subj">${esc(r.subject || '(No Subject)')}</span>${r.flagged ? `<span class="fl">${icon('flag', 13)}</span>` : ''}${r.count > 1 ? `<span class="cnt">${r.count}${icon('chevron', 11)}</span>` : ''}</div>
<div class="prev">${esc(r.preview)}</div>`;
}

export function draw() {
  const r = visibleRange(box.scrollTop, box.clientHeight, rowHeight, total);
  for (const [i, d] of drawn) {
    if (i < r.start || i >= r.end) { d.el.remove(); drawn.delete(i); }
  }
  const add = [];
  for (let i = r.start; i < r.end; i++) {
    const row = rowAt(i);
    let d = drawn.get(i);
    if (!d) {
      d = { el: h('div.row', { role: 'option', draggable: true, style: `top:${i * rowHeight}px` }), html: null };
      d.el.dataset.i = i;
      drawn.set(i, d);
      add.push(d.el);
    }
    const html = row ? rowHtml(row) : '';
    if (html !== d.html) { d.el.innerHTML = html; d.html = html; }
    const on = !!row && sel.has(row.key);
    const up = on && i > 0 && sel.has(rowAt(i - 1)?.key);
    const down = on && sel.has(rowAt(i + 1)?.key);
    const next = !on && sel.has(rowAt(i + 1)?.key);
    const cls = `row${on ? ' sel' : ''}${up ? ' joined' : ''}${down ? ' joins' : ''}${next ? ' presel' : ''}`;
    if (d.el.className !== cls) d.el.className = cls;
    d.el.setAttribute('aria-selected', on);
  }
  canvas.append(...add);
}

const redrawAll = () => { for (const d of drawn.values()) d.el.remove(); drawn.clear(); draw(); };
export function densityChanged() {
  applyDensity();
  canvas.style.height = `${total * rowHeight + 8}px`;
  redrawAll();
}

function reveal(i) {
  const t = scrollFor(i, rowHeight, box.scrollTop, box.clientHeight);
  if (t !== box.scrollTop) box.scrollTop = t;
}

/** Makes sure the rows a..b are loaded, with a single question however many they are. */
async function ensure(a, b) {
  for (let i = 0; i < 5; i++) {
    const missing = pagesFor(a, b + 1).filter((p) => !pages.get(p)?.length);
    if (!missing.length) return true;
    const v = version;
    const first = missing[0];
    const n = missing[missing.length - 1] - first + 1;
    const { rows } = await call('list', { view: view(), offset: first * PAGE, limit: n * PAGE });
    if (v !== version) continue; // the list moved meanwhile
    for (let k = 0; k < n; k++) pages.set(first + k, rows.slice(k * PAGE, (k + 1) * PAGE));
    return true;
  }
  return false;
}

export async function selectIndex(i, extend = false) {
  if (total === 0) return;
  i = Math.max(0, Math.min(total - 1, i));
  if (extend) {
    const [a, b] = sel.bounds(i);
    if (!(await ensure(a, b))) return;
    const rows = [];
    for (let k = a; k <= b; k++) if (rowAt(k)) rows.push(rowAt(k));
    sel.range(i, rows);
  } else {
    if (!rowAt(i) && !(await ensure(i, i))) return;
    if (rowAt(i)) sel.only(i, rowAt(i));
  }
  reveal(i);
  draw();
  listeners.select();
}

export async function selectAll() {
  if (!total || S.place.outbox) return;
  try {
    const { rows } = await call('list', { view: view(), offset: 0, limit: 1000000 });
    for (let k = 0; k * PAGE < rows.length; k++) pages.set(k, rows.slice(k * PAGE, (k + 1) * PAGE));
    sel.anchor = 0;
    sel.range(rows.length - 1, rows);
    draw();
    listeners.select();
  } catch (e) { fail(e); }
}

/** Selects the row holding this message if it is loaded. */
export function selectMessage(id) {
  for (const [p, rows] of pages) {
    const i = rows.findIndex((r) => r.ids.includes(id));
    if (i >= 0) { selectIndex(p * PAGE + i); return true; }
  }
  return false;
}

/** The selected rows that are loaded, in list order. */
export const selectedRows = () => [...pages.entries()].sort((a, b) => a[0] - b[0]).flatMap(([, rows]) => rows).filter((r) => sel.has(r.key));

export const neighbours = () => [sel.focus + 1, sel.focus - 1].map(rowAt).filter(Boolean);

// ---- input ----
let frame = 0;
box.addEventListener('scroll', () => {
  box.classList.toggle('scrolled', box.scrollTop > 0);
  if (frame) return;
  frame = requestAnimationFrame(() => { frame = 0; draw(); fill(); });
}, { passive: true });
new ResizeObserver(() => { draw(); fill(); }).observe(box);

const indexFrom = (e) => { const el = e.target.closest?.('.row'); return el ? Number(el.dataset.i) : -1; };

box.addEventListener('mousedown', (e) => {
  const i = indexFrom(e);
  const row = rowAt(i);
  if (!row) return;
  if (e.button === 2) {
    if (!sel.has(row.key)) selectIndex(i);
    return;
  }
  if (e.button !== 0) return;
  if (e.shiftKey) selectIndex(i, true);
  else if (e.ctrlKey) { sel.toggle(i, row); draw(); listeners.select(); } else if (!sel.has(row.key)) selectIndex(i);
});
box.addEventListener('click', (e) => {
  const i = indexFrom(e);
  // Reducing a multiple selection waits for the click, so that it can be dragged.
  if (!e.shiftKey && !e.ctrlKey && sel.size > 1 && rowAt(i)) selectIndex(i);
});
box.addEventListener('dblclick', (e) => { const row = rowAt(indexFrom(e)); if (row) listeners.open(row); });
box.addEventListener('contextmenu', (e) => { e.preventDefault(); if (rowAt(indexFrom(e))) listeners.menu(e.clientX, e.clientY); });

box.addEventListener('dragstart', (e) => {
  if (!sel.ids().length) { e.preventDefault(); return; }
  e.dataTransfer.effectAllowed = 'move';
  e.dataTransfer.setData('text/x-mail', JSON.stringify(sel.ids()));
  const ghost = h('div', { style: 'position:fixed;top:-100px;left:0;padding:7px 14px;border-radius:16px;background:var(--accent);color:#fff;font-weight:600' }, plural(sel.size, threaded() ? 'conversation' : 'message'));
  document.body.append(ghost);
  e.dataTransfer.setDragImage(ghost, -8, -4);
  setTimeout(() => ghost.remove());
});

box.addEventListener('keydown', (e) => {
  if (e.ctrlKey || e.altKey || e.metaKey) return;
  const page = Math.max(1, Math.floor(box.clientHeight / rowHeight) - 1);
  const step = { ArrowDown: 1, j: 1, ArrowUp: -1, k: -1, PageDown: page, PageUp: -page, Home: -Infinity, End: Infinity }[e.key];
  if (step !== undefined) {
    e.preventDefault();
    const from = sel.focus < 0 ? (step > 0 ? -1 : total) : sel.focus;
    selectIndex(step === Infinity ? total - 1 : step === -Infinity ? 0 : from + step, e.shiftKey);
  } else if (e.key === 'Enter' && sel.size) {
    e.preventDefault();
    const row = rowAt(sel.focus);
    if (row) listeners.open(row);
  }
});
