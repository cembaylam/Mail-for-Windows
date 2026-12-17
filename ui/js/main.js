// The main window: connects the panes, the toolbar, the keyboard and events from Rust.
import { $, h, call, on, attempt, toast, fail } from './api.js';
import { icon } from './icons.js';
import { S, account, folder, placeRole, samePlace } from './state.js';
import * as list from './list.js';
import * as sidebar from './sidebar.js';
import * as reader from './reader.js';
import * as sheets from './sheets.js';
import { openMenu, menuBelow } from './menu.js';
import { quoteDate, plural, useClock } from './lib/format.js';
import { accountTree } from './lib/tree.js';

const { sel } = list;

// ---- data ----------------------------------------------------------------------------------
async function loadFolders() {
  const f = await call('folders');
  S.folders = f.folders;
  S.flagged = f.flagged;
  S.outbox = f.outbox;
  const gone = (S.place.folder && !folder(S.place.folder)) || (S.place.outbox && !S.outbox.length);
  if (gone) {
    S.place = { role: 'inbox' };
    sidebar.draw();
    await list.open();
  } else sidebar.draw();
}

async function loadSettings() {
  const b = await call('bootstrap');
  const old = S.general;
  useClock(b.clock24);
  Object.assign(S, { general: b.general, accounts: b.accounts, statuses: b.statuses, settingsPath: b.settingsPath, problem: b.problem });
  if (b.general.previewLines !== old.previewLines) list.densityChanged();
  if (b.general.loadRemoteImages !== old.loadRemoteImages) reader.forgetBodies();
  drawProblem();
  window.dispatchEvent(new Event('accounts-changed'));
  return b.general.conversations !== old.conversations;
}

let running = false;
let again = false;
/** Refreshes everything visible; calls made meanwhile are merged into one more round. */
async function refresh() {
  if (running) { again = true; return; }
  running = true;
  try {
    do {
      again = false;
      await Promise.all([loadFolders(), list.refresh()]);
      await reader.show();
    } while (again);
  } catch (e) { fail(e); } finally { running = false; }
}

function drawProblem() {
  const auth = Object.entries(S.statuses).find(([id, s]) => s.state === 'auth' && account(Number(id)));
  const out = [];
  const banner = (text, button, run) => out.push(h('div.banner', null, h('span', { html: icon('alert', 15) }), h('div', null, text), h('button.linkish', { onclick: run }, button)));
  if (S.problem) banner(`The settings file has a mistake, so the last good settings are in use. ${S.problem}`, 'Open', () => attempt('open_settings_file'));
  if (auth) {
    const a = account(Number(auth[0]));
    banner(`“${a.label}” needs its password.`, 'Sign In', () => sheets.accountForm(a));
  }
  $('#problem').replaceChildren(...out);
}

// ---- navigation ----------------------------------------------------------------------------
const searchBox = h('input.input', { placeholder: 'Search', spellcheck: false });

async function go(place) {
  const same = samePlace(place, S.place) && !list.search.text && !Object.values(list.filter).some(Boolean);
  S.place = place;
  searchBox.value = '';
  list.search.text = '';
  Object.keys(list.filter).forEach((k) => { list.filter[k] = false; });
  drawScope();
  drawFilter();
  sidebar.draw();
  localStorage.setItem('place', JSON.stringify(place));
  list.focusList();
  if (!same) await list.open();
}

let searchTimer;
function setSearch(text, everywhere) {
  const was = list.search.text;
  list.search.text = text;
  if (everywhere !== undefined) list.search.everywhere = everywhere;
  else if (!was) list.search.everywhere = true;
  if (searchBox.value !== text) searchBox.value = text;
  drawScope();
  clearTimeout(searchTimer);
  searchTimer = setTimeout(() => list.open(), text ? 60 : 0);
}

const shortTitle = () => (S.place.flagged ? 'Flagged' : S.place.outbox ? 'Outbox' : { inbox: 'Inbox', drafts: 'Drafts', sent: 'Sent' }[placeRole()] || folder(S.place.folder)?.name || 'Mailbox');

function drawScope() {
  const box = $('#scope');
  box.hidden = !list.search.text.trim();
  const b = (t, everywhere) => h(`button${list.search.everywhere === everywhere ? '.on' : ''}`, { onclick: () => setSearch(list.search.text, everywhere) }, t);
  box.replaceChildren('Search:', b('All Mailboxes', true), b(shortTitle(), false));
  $('.search button').hidden = !list.search.text;
}

// ---- actions -------------------------------------------------------------------------------
const undoStack = [];
function offerUndo(text, run) {
  const once = () => {
    const i = undoStack.indexOf(once);
    if (i >= 0) { undoStack.splice(i, 1); run(); }
  };
  undoStack.push(once);
  if (undoStack.length > 30) undoStack.shift();
  toast(text, { action: 'Undo', run: once });
}
const undo = () => undoStack[undoStack.length - 1]?.();

const what = (n) => plural(n, 'message');
const anyRow = (test) => list.selectedRows().some(test);

/** Runs a command that takes messages out of the list, and offers to undo it. */
async function moving(command, args, text, all) {
  if (all) list.selectNextAfterRemoval();
  const m = await attempt(command, args);
  if (m?.length) offerUndo(text, () => attempt('undo_move', { moved: m }));
}

const toRole = (role, name) => async () => {
  const x = sel.ids();
  if (x.length && placeRole() !== role) await moving('move_to_role', { ids: x, role }, `${what(x.length)} moved to ${name}`, true);
};
const toFolder = (x, dest) => moving('move_to_folder', { ids: x, dest }, `${what(x.length)} moved to ${folder(dest)?.name}`, x.join() === sel.ids().join());

async function remove(some) {
  if (S.place.outbox) {
    const o = list.rowAt(sel.focus)?.outbox;
    if (o) attempt('cancel_send', { id: o.id, reopen: false });
    return;
  }
  const x = some || sel.ids();
  if (!x.length) return;
  if (placeRole() === 'trash' && !(await sheets.confirm(`Erase ${what(x.length)}?`, 'This cannot be undone.', 'Erase'))) return;
  await moving('delete', { ids: x }, `${what(x.length)} moved to Trash`, !some);
}

const setFlag = (flag, value, ids = sel.ids()) => ids.length && attempt('set_flag', { ids, flag, value });
const toggleRead = () => setFlag('seen', anyRow((r) => r.unread));
const toggleFlag = async () => {
  if (anyRow((r) => r.flagged)) return setFlag('flagged', false);
  // A flag on a conversation goes to one message, not to all of them.
  const m = sel.size === 1 && await reader.currentMessage();
  return setFlag('flagged', true, m ? [m.id] : sel.ids());
};

const respond = (mode) => async (m) => {
  const target = m?.id ? m : await reader.currentMessage();
  if (target) attempt('compose_reply', { id: target.id, mode, date: quoteDate(target.date) });
};
const reply = respond('reply');
const replyAll = respond('replyall');
const forward = respond('forward');
const edit = (m) => attempt('compose_draft', { id: m.id });

function compose() {
  if (!S.accounts.length) return sheets.addAccount(true);
  const f = S.place.folder && folder(S.place.folder);
  return attempt('compose_new', { account: f ? f.accountId : (reader.accountOfShown() || S.accounts[0]).id });
}

async function openRow(row) {
  if (row.outbox) {
    if (row.outbox.state !== 'sending') attempt('cancel_send', { id: row.outbox.id, reopen: true });
  } else if (placeRole() === 'drafts') edit({ id: row.ids[0] });
  else {
    const m = await reader.currentMessage();
    if (m?.draft) edit(m);
  }
}

const sync = () => attempt('sync_now');
const junkOrNot = () => (placeRole() === 'junk' ? toRole('inbox', 'Inbox')() : toRole('junk', 'Junk')());

/** Mailboxes the selection can move to. */
function destinations() {
  const a = list.selectedRows()[0]?.accountId;
  return accountTree(S.folders.filter((f) => f.accountId === a))
    .filter((n) => n.selectable && !['drafts', 'sent'].includes(n.role) && n.id !== S.place.folder);
}
const ROLE_ICON = { inbox: 'inbox', archive: 'archive', junk: 'junk', trash: 'trash' };
function moveMenu() {
  const x = sel.ids();
  if (!x.length) return;
  menuBelow($('#t-move'), destinations().map((n) => ({ title: '\u2003'.repeat(n.depth) + n.title, icon: ROLE_ICON[n.role] || 'folder', run: () => toFolder(x, n.id) })));
}

function contextMenu(x, y) {
  const o = list.rowAt(sel.focus)?.outbox;
  if (o) {
    const off = o.state === 'sending';
    openMenu([
      { title: 'Send Now', icon: 'retry', off, run: () => attempt('retry_send', { id: o.id }) },
      { title: 'Edit', icon: 'compose', off, run: () => attempt('cancel_send', { id: o.id, reopen: true }) },
      { title: 'Delete', icon: 'trash', off, run: () => remove() },
    ], x, y);
    return;
  }
  const off = sel.size !== 1;
  const unread = anyRow((r) => r.unread);
  const role = placeRole();
  openMenu([
    ...(role === 'drafts' ? [{ title: 'Continue Writing', icon: 'compose', off, run: () => openRow(list.rowAt(sel.focus)) }] : [
      { title: 'Reply', icon: 'reply', key: 'Ctrl+R', off, run: reply },
      { title: 'Reply All', icon: 'replyall', key: 'Ctrl+Shift+R', off, run: replyAll },
      { title: 'Forward', icon: 'forward', key: 'Ctrl+Shift+F', off, run: forward }]),
    '-',
    { title: unread ? 'Mark as Read' : 'Mark as Unread', icon: unread ? 'read' : 'unread', key: 'U', run: toggleRead },
    { title: anyRow((r) => r.flagged) ? 'Remove Flag' : 'Flag', icon: 'flag', key: 'L', run: toggleFlag },
    '-',
    { title: 'Archive', icon: 'archive', key: 'E', off: role === 'archive' || role === 'drafts', run: toRole('archive', 'Archive') },
    { title: role === 'junk' ? 'Not Junk' : 'Move to Junk', icon: role === 'junk' ? 'inbox' : 'junk', off: role === 'drafts' || role === 'sent', run: junkOrNot },
    { title: 'Move to…', icon: 'move', run: moveMenu },
    '-',
    { title: role === 'trash' ? 'Erase…' : 'Move to Trash', icon: 'trash', key: 'Del', run: () => remove() },
  ], x, y);
}

// ---- toolbar -------------------------------------------------------------------------------
function buildToolbar() {
  const tool = (id, ic, title, run) => h(`button.tool#t-${id}`, { title, html: icon(ic, 18), onmousedown: (e) => e.preventDefault(), onclick: () => run() });
  const search = h('div.search', { html: icon('search', 15) }, searchBox,
    h('button', { title: 'Clear', hidden: true, html: icon('close', 13), onclick: () => { setSearch(''); list.focusList(); } }));
  searchBox.addEventListener('input', () => setSearch(searchBox.value));
  searchBox.addEventListener('keydown', (e) => {
    e.stopPropagation();
    if (e.key === 'Escape') { setSearch(''); list.focusList(); } else if (e.key === 'Enter' || e.key === 'ArrowDown') {
      e.preventDefault();
      list.focusList();
      if (sel.size === 0) list.selectIndex(0);
    } else if (e.key === 'F5' || (e.ctrlKey && !/^[acvxz]$/i.test(e.key))) key(e);
  });
  $('#tools').append(
    tool('get', 'getmail', 'Get Mail (F5)', sync), tool('new', 'compose', 'New Message (Ctrl+N)', compose), h('div.gap'),
    tool('archive', 'archive', 'Archive (E)', toRole('archive', 'Archive')), tool('trash', 'trash', 'Move to Trash (Del)', remove), tool('junk', 'junk', 'Junk', junkOrNot), h('div.gap'),
    tool('reply', 'reply', 'Reply (Ctrl+R)', reply), tool('replyall', 'replyall', 'Reply All (Ctrl+Shift+R)', replyAll), tool('forward', 'forward', 'Forward (Ctrl+Shift+F)', forward), h('div.gap'),
    tool('flag', 'flag', 'Flag (L)', toggleFlag), tool('move', 'move', 'Move to…', moveMenu),
    h('div.sp'), search);
}

function updateToolbar() {
  const any = sel.ids().length > 0;
  const role = placeRole();
  const draft = role === 'drafts';
  const noReply = !any || sel.size !== 1 || draft;
  const none = !S.accounts.length;
  const off = {
    get: none, new: none, archive: !any || draft || role === 'archive', trash: !any && !(S.place.outbox && sel.size), junk: !any || draft || role === 'sent',
    reply: noReply, replyall: noReply, forward: noReply, flag: !any, move: !any,
  };
  for (const [k, v] of Object.entries(off)) $(`#t-${k}`).disabled = v;
  $('#t-flag').classList.toggle('on', any && sel.size === 1 && reader.shownMessages().some((m) => m.flagged));
}

function drawFilter() {
  const b = $('#filter');
  b.innerHTML = icon('filter', 17);
  b.classList.toggle('on', Object.values(list.filter).some(Boolean));
}
$('#filter').addEventListener('click', (e) => {
  const f = (k, title, ic) => ({ title, icon: list.filter[k] ? 'check' : ic, run: () => { list.filter[k] = !list.filter[k]; drawFilter(); list.open(); } });
  menuBelow(e.currentTarget, [f('unread', 'Unread Only', 'unread'), f('flagged', 'Flagged Only', 'flag'), f('attachments', 'With Attachments', 'clip')], { align: 'right' });
});

// ---- keyboard ------------------------------------------------------------------------------
function commands() {
  const c = [
    { title: 'New Message', icon: 'compose', key: 'Ctrl+N', run: compose },
    { title: 'Get Mail', icon: 'getmail', key: 'F5', run: sync },
  ];
  const x = sel.ids();
  if (x.length) {
    if (sel.size === 1) {
      c.push({ title: 'Reply', icon: 'reply', key: 'Ctrl+R', run: reply }, { title: 'Reply All', icon: 'replyall', key: 'Ctrl+Shift+R', run: replyAll },
        { title: 'Forward', icon: 'forward', key: 'Ctrl+Shift+F', run: forward });
    }
    c.push({ title: 'Archive', icon: 'archive', key: 'E', run: toRole('archive', 'Archive') }, { title: 'Move to Trash', icon: 'trash', key: 'Del', run: () => remove() },
      { title: 'Mark as Read or Unread', icon: 'read', key: 'U', run: toggleRead }, { title: 'Flag or Unflag', icon: 'flag', key: 'L', run: toggleFlag },
      { title: placeRole() === 'junk' ? 'Not Junk' : 'Move to Junk', icon: 'junk', run: junkOrNot });
    for (const n of destinations()) if (!['junk', 'trash'].includes(n.role)) c.push({ title: `Move to ${n.title}`, icon: 'move', run: () => toFolder(x, n.id) });
  }
  c.push({ title: 'Go to Inbox', icon: 'inbox', key: 'Ctrl+1', run: () => go({ role: 'inbox' }) }, { title: 'Go to Flagged', icon: 'flag', key: 'Ctrl+2', run: () => go({ flagged: true }) },
    { title: 'Go to Drafts', icon: 'drafts', key: 'Ctrl+3', run: () => go({ role: 'drafts' }) }, { title: 'Go to Sent', icon: 'sent', key: 'Ctrl+4', run: () => go({ role: 'sent' }) });
  for (const a of S.accounts) {
    for (const n of accountTree(S.folders.filter((f) => f.accountId === a.id))) {
      if (n.selectable) c.push({ title: `Go to ${n.title}`, sub: a.label, icon: ROLE_ICON[n.role] || 'folder', run: () => go({ folder: n.id }) });
    }
  }
  c.push({ title: 'Settings', icon: 'settings', key: 'Ctrl+,', run: () => sheets.settings() }, { title: 'Add Account', icon: 'plus', run: () => sheets.addAccount() },
    { title: 'Edit Settings File', icon: 'file', run: () => attempt('open_settings_file') });
  return c;
}

const KEYS = {
  'C-n': compose, 'C-r': reply, 'C-S-r': replyAll, 'C-S-f': forward, 'C-z': undo,
  'C-f': () => { searchBox.focus(); searchBox.select(); },
  'C-k': () => sheets.palette(commands(), (q) => { setSearch(q, true); list.focusList(); }),
  'C-,': () => sheets.settings(),
  'C-a': () => { list.focusList(); list.selectAll(); },
  'C-1': () => go({ role: 'inbox' }), 'C-2': () => go({ flagged: true }), 'C-3': () => go({ role: 'drafts' }), 'C-4': () => go({ role: 'sent' }),
  F5: sync, Delete: () => remove(), Backspace: () => remove(), e: toRole('archive', 'Archive'), u: toggleRead, l: toggleFlag,
  Escape: () => { if (list.search.text) setSearch(''); list.focusList(); },
  ' ': () => { if (!reader.pageDown(false)) list.selectIndex(sel.focus + 1); },
  'S- ': () => reader.pageDown(true),
};
function key(e) {
  if (sheets.sheetOpen()) { if (e.key === 'Escape') sheets.escape(); return; }
  const combo = `${e.ctrlKey ? 'C-' : ''}${e.shiftKey ? 'S-' : ''}${e.altKey ? 'A-' : ''}${e.key.length === 1 ? e.key.toLowerCase() : e.key}`;
  const run = KEYS[combo];
  // One letter too many must not archive a second message.
  if (run && e.repeat && /^(e|u|l|C-n|C-r)$/.test(combo)) e.preventDefault();
  else if (run) { e.preventDefault(); run(); } else if (/^(C-(S-)?[pgjuseo]|F3|F7|C-F5)$/.test(combo)) e.preventDefault(); // leftovers of the browser
}
document.addEventListener('keydown', key);
document.addEventListener('contextmenu', (e) => { if (!e.target.closest('input, textarea')) e.preventDefault(); });
// Files dropped here would otherwise replace the app.
for (const t of ['dragover', 'drop']) document.addEventListener(t, (e) => e.preventDefault());

// ---- resizing panes ------------------------------------------------------------------------
for (const [id, prop, min, max] of [['#grip1', '--sidebar', 170, 340], ['#grip2', '--list', 250, 560]]) {
  const root = document.documentElement;
  const saved = localStorage.getItem(prop);
  if (saved) root.style.setProperty(prop, saved);
  const grip = $(id);
  grip.addEventListener('pointerdown', (e) => {
    grip.setPointerCapture(e.pointerId);
    const left = id === '#grip1' ? 0 : $('#sidebar').offsetWidth;
    const move = (ev) => root.style.setProperty(prop, `${Math.round(Math.max(min, Math.min(max, ev.clientX - left)))}px`);
    grip.addEventListener('pointermove', move);
    grip.addEventListener('pointerup', () => {
      grip.removeEventListener('pointermove', move);
      localStorage.setItem(prop, root.style.getPropertyValue(prop));
    }, { once: true });
  });
}

// ---- events from Rust ----------------------------------------------------------------------
async function onEvent(e) {
  if (e.type === 'changed' || e.type === 'newMail') await refresh();
  else if (e.type === 'outbox') {
    await loadFolders();
    sidebar.drawStatus();
    if (S.place.outbox) { await list.refresh(); await reader.show(); }
  } else if (e.type === 'status') {
    const was = S.statuses[e.accountId]?.state;
    S.statuses[e.accountId] = e.status;
    sidebar.drawStatus();
    if (e.status.state !== was) { sidebar.draw(); drawProblem(); list.header(); }
  } else if (e.type === 'sent') toast('Message sent');
  else if (e.type === 'sendFailed') toast(`“${e.subject || 'Message'}” could not be sent. ${e.message}`, { bad: true, action: 'Show', run: () => go({ outbox: true }) });
  else if (e.type === 'problem') toast(e.message, { bad: true });
  else if (e.type === 'settings') {
    const before = S.accounts.length;
    const regroup = await loadSettings();
    await loadFolders();
    sidebar.drawStatus();
    if (regroup || before !== S.accounts.length) await list.open();
    else await refresh();
    if (!S.accounts.length && !sheets.sheetOpen()) sheets.addAccount(true);
  }
}

async function showMessage(id) {
  if (list.selectMessage(id)) return;
  const t = await attempt('thread', { id, threaded: false });
  if (!t?.length) return;
  await go({ folder: t[0].folderId });
  list.selectMessage(id);
}

// ---- start ---------------------------------------------------------------------------------
async function markFolderRead(f) {
  const view = { folder: f.id, role: null, flagged: false, query: '', onlyUnread: true, onlyFlagged: false, onlyAttachments: false, threaded: false };
  setFlag('seen', true, (await attempt('all_ids', { view })) || []);
}

async function start() {
  buildToolbar();
  drawFilter();
  reader.listen({ reply, replyAll, forward, edit, remove, changed: updateToolbar, say: toast, search: (q) => setSearch(q, true) }, key);
  list.listen({ select: () => { reader.show(); updateToolbar(); }, open: openRow, menu: contextMenu });
  sidebar.listen({
    go,
    drop: toFolder,
    settings: (id) => (id ? sheets.accountForm(account(id)) : sheets.settings()),
    menu: async (kind, f) => {
      if (kind === 'read') markFolderRead(f);
      else if (await sheets.confirm(`Erase ${what(f.total)}?`, 'This cannot be undone.', 'Erase All')) attempt('empty_folder', { folder: f.id });
    },
  });
  on('mail', (e) => onEvent(e).catch(fail));
  on('show-message', showMessage);
  on('sending', ({ id, seconds }) => {
    if (seconds > 0) toast('Sending message…', { action: 'Undo', ms: seconds * 1000, run: () => attempt('cancel_send', { id, reopen: true }) });
  });
  try {
    const p = JSON.parse(localStorage.getItem('place'));
    if (p && !p.outbox) S.place = p;
  } catch (e) { /* first start */ }
  try {
    await loadSettings();
    list.applyDensity();
    await loadFolders();
    await list.open();
    sidebar.drawStatus();
    updateToolbar();
  } catch (e) { fail(e); }
  await call('ready');
  if (S.accounts.length) list.focusList();
  else sheets.addAccount(true);
  // Dates grow old even when no mail arrives.
  setInterval(() => list.draw(), 60000);
}
window.mail = { S, list, go, setSearch }; // used by the window tests
start();
