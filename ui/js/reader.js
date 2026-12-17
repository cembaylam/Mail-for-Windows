// The reading pane: one message, or a conversation as a stack of cards.
import { $, h, call, attempt, fail } from './api.js';
import { icon } from './icons.js';
import { S, account } from './state.js';
import { sel, threaded, neighbours } from './list.js';
import { headerDate, longDate, initials, hue, people, fileSize, fileIcon, plural } from './lib/format.js';
import { openMenu } from './menu.js';

const pane = $('#thread');
const PARTS = 'http://mail.localhost';
let act = {};
let onKey = () => {};
export const listen = (a, key) => { act = a; onKey = key; };

let cards = new Map(); // message id -> card
let metas = []; // newest first
let version = 0;
let shown = null; // the key of the row on display
let readTimer;

export const shownMessages = () => metas;

/** The message that Reply and friends act on: the one last clicked, or else the newest. */
export const currentMessage = async () => {
  // A key can follow a click faster than the message loads.
  await showing;
  const focused = document.activeElement?.closest?.('.msg');
  return (focused && metas.find((m) => m.id === Number(focused.dataset.id))) || metas[0] || null;
};
export const accountOfShown = () => (metas[0] ? account(metas[0].accountId) : S.accounts[0]);

// ---- message bodies, kept for quick return and loaded ahead for the neighbours ----
const opened = new Map();
function body(id, remote = false) {
  const key = `${id}${remote ? 'r' : ''}`;
  let p = opened.get(key);
  if (p) opened.delete(key);
  else {
    p = call('open_message', { id, remote });
    p.catch(() => opened.delete(key));
  }
  opened.set(key, p);
  if (opened.size > 60) opened.delete(opened.keys().next().value);
  return p;
}
export const forgetBodies = () => opened.clear();

async function prefetch() {
  for (const row of neighbours()) {
    if (row.outbox) continue;
    try {
      const t = await call('thread', { id: row.ids[0], threaded: threaded() });
      const want = t.filter((m) => !m.seen && m.hasBody);
      const newest = t[t.length - 1];
      if (newest?.hasBody && !want.includes(newest)) want.push(newest);
      want.slice(-4).forEach((m) => body(m.id).catch(() => {}));
    } catch (e) { /* only an optimisation */ }
  }
}

// ---- showing ----
let showing = Promise.resolve();
export const show = () => { showing = render(); return showing; };

async function render() {
  const v = ++version;
  const ids = sel.ids();
  const key = sel.single();
  if (sel.size !== 1 || !ids.length) {
    clearTimeout(readTimer);
    metas = [];
    cards.clear();
    shown = null;
    pane.classList.remove('conv', 'scrolled');
    const waiting = key !== null && S.outbox.find((o) => -o.id === key);
    if (waiting) pane.replaceChildren(outboxView(waiting));
    else if (sel.size > 1) pane.replaceChildren(h('div.none', null, `${plural(sel.size, threaded() ? 'conversation' : 'message')} selected`));
    else pane.replaceChildren(h('div.none', null, S.accounts.length ? 'No Message Selected' : ''));
    act.changed();
    return;
  }
  const same = shown === key;
  if (!same) clearTimeout(readTimer);
  let list;
  try {
    list = await call('thread', { id: ids[0], threaded: threaded() });
  } catch (e) {
    if (v === version) fail(e);
    return;
  }
  if (v !== version || !list.length) return;
  list = list.slice().reverse();
  metas = list;
  if (!same) {
    cards = new Map();
    pane.replaceChildren();
    pane.scrollTop = 0;
    shown = key;
  }
  pane.classList.toggle('conv', list.length > 1);
  for (const [id, c] of cards) {
    if (!list.some((m) => m.id === id)) { c.el.remove(); cards.delete(id); }
  }
  let prev = null;
  list.forEach((m, i) => {
    let c = cards.get(m.id);
    if (c) c.update(m);
    else {
      // Arrived while reading: announce it folded instead of pushing the text away.
      c = card(m, list.length === 1 || (!same && (i === 0 || !m.seen)));
      cards.set(m.id, c);
      if (prev) prev.after(c.el);
      else pane.prepend(c.el);
    }
    prev = c.el;
  });
  act.changed();
  if (same) return;
  // Skimming with the arrow keys should not mark everything as read.
  const unseen = list.filter((m) => !m.seen && cards.get(m.id).isOpen()).map((m) => m.id);
  if (unseen.length) readTimer = setTimeout(() => attempt('set_flag', { ids: unseen, flag: 'seen', value: true }), 350);
  setTimeout(() => v === version && prefetch(), 60);
}

function outboxView(o) {
  const busy = o.state === 'sending';
  const failed = o.state === 'failed';
  return h('div.none', null,
    h('span', null, failed ? 'This message could not be sent' : busy ? 'Sending…' : 'Waiting to be sent'),
    o.error ? h('div.err', { style: 'max-width:440px;margin:0;letter-spacing:0;font-weight:400' }, o.error) : null,
    h('div', { style: 'display:flex;gap:8px;font-size:13px;letter-spacing:0' },
      h('button.btn.primary', { disabled: busy, onclick: () => attempt('retry_send', { id: o.id }) }, failed ? 'Try Again' : 'Send Now'),
      h('button.btn', { disabled: busy, onclick: () => attempt('cancel_send', { id: o.id, reopen: true }) }, 'Edit'),
      h('button.btn.danger', { disabled: busy, onclick: () => attempt('cancel_send', { id: o.id, reopen: false }) }, 'Delete')));
}

function card(m, open) {
  const el = h('article.msg', { tabIndex: -1 });
  el.dataset.id = m.id;
  const head = h('div.mh');
  const content = h('div.body');
  el.append(head, content);
  let loaded = false;
  let expanded = false;

  const details = () => {
    const line = (label, list) => (list.length ? h('div', null, h('b', null, `${label}: `), list.map((a) => (a.name ? `${a.name} <${a.email}>` : a.email)).join(', ')) : null);
    return [line('From', [m.from]), line('To', m.to), line('Cc', m.cc), line('Bcc', m.bcc), line('Reply-To', m.replyTo), h('div', null, h('b', null, 'Date: '), longDate(m.date))];
  };
  const drawHead = () => {
    const all = [...m.to, ...m.cc, ...m.bcc];
    const to = h(`div.to${expanded ? '.open' : ''}`, {
      title: expanded ? '' : 'Show details',
      onclick: (e) => {
        e.stopPropagation();
        if (String(getSelection())) return;
        expanded = !expanded;
        drawHead();
      },
    }, ...(expanded ? details() : [all.length ? `To: ${people(all, 4)}` : 'No recipients']));
    const tool = (name, title, run) => h('button.tool', { title, html: icon(name, 15), onclick: (e) => { e.stopPropagation(); run(m); } });
    head.replaceChildren(
      h('div.avatar', { style: `--h:${hue(m.from.email)}` }, initials(m.from.name, m.from.email)),
      h('div.who', null,
        h('div.name', { title: m.from.email }, m.seen ? null : h('span.nd'), m.from.name || m.from.email || '(Unknown Sender)'),
        h('div.sub', null, m.subject || '(No Subject)'),
        h('div.peek', null, m.preview),
        to),
      h('div.side', null,
        h('span', { title: longDate(m.date) }, headerDate(m.date)),
        h('div.ic', { html: `${m.hasAttachments ? icon('clip', 14) : ''}${m.answered ? icon('reply', 14) : ''}${m.flagged ? `<span class="fl">${icon('flag', 14)}</span>` : ''}` }),
        h('div.acts', null, m.draft
          ? tool('compose', 'Continue Writing', act.edit)
          : [tool('reply', 'Reply', act.reply), tool('replyall', 'Reply All', act.replyAll), tool('forward', 'Forward', act.forward)])));
  };

  const setOpen = (o) => {
    el.classList.toggle('closed', !o);
    if (o && !loaded) { loaded = true; loadBody(m, content); }
  };
  const mark = (flag, value) => attempt('set_flag', { ids: [m.id], flag, value });
  head.addEventListener('click', (e) => {
    if (!pane.classList.contains('conv') || String(getSelection()) || e.target.closest('button')) return;
    const closed = el.classList.contains('closed');
    setOpen(closed);
    if (closed && !m.seen) mark('seen', true);
  });
  head.addEventListener('contextmenu', (e) => {
    e.preventDefault();
    openMenu([
      { title: 'Copy Address', run: () => navigator.clipboard.writeText(m.from.email) },
      { title: `Search Messages from ${m.from.name || m.from.email}`, run: () => act.search(`from:${m.from.email}`) },
      '-',
      { title: m.seen ? 'Mark as Unread' : 'Mark as Read', run: () => mark('seen', !m.seen) },
      { title: m.flagged ? 'Remove Flag' : 'Flag', run: () => mark('flagged', !m.flagged) },
      { title: 'Move This Message to Trash', run: () => act.remove([m.id]) },
    ], e.clientX, e.clientY);
  });
  drawHead();
  setOpen(open);
  return {
    el,
    isOpen: () => !el.classList.contains('closed'),
    update(next) {
      const changed = JSON.stringify(next) !== JSON.stringify(m);
      m = next;
      if (changed) drawHead();
    },
  };
}

async function loadBody(m, into, remote = false) {
  const wait = setTimeout(() => {
    if (!into.childElementCount) into.replaceChildren(h('div.wait', null, h('div.spin'), 'Loading message…'));
  }, 180);
  let o;
  try {
    o = await body(m.id, remote);
  } catch (e) {
    const retry = () => { into.replaceChildren(); loadBody(m, into, remote); };
    into.replaceChildren(h('div.wait', null, e.message || String(e), h('button.btn', { onclick: retry }, 'Try Again')));
    return;
  } finally {
    clearTimeout(wait);
  }
  const parts = [];
  if (o.blocked) {
    parts.push(h('div.remote', null, h('span', null, 'Remote pictures are hidden to protect your privacy.'),
      h('button.btn', { onclick: (e) => { e.target.disabled = true; loadBody(m, into, true); } }, 'Load Pictures')));
  }
  const frame = h('iframe', { title: 'Message', sandbox: 'allow-same-origin', srcdoc: o.html });
  frame.addEventListener('load', () => dress(frame, m));
  parts.push(frame);
  if (o.attachments.length) parts.push(files(m, o.attachments));
  into.replaceChildren(...parts);
}

/** Sizes the message to its content and takes over what its own page must not do. */
function dress(frame, m) {
  const doc = frame.contentDocument;
  if (!doc?.body) return;
  foldQuotes(frame, doc, m);
  let width = 0;
  const fit = () => {
    const b = doc.body;
    if (!b) return;
    if (frame.clientWidth !== width) {
      width = frame.clientWidth;
      b.style.zoom = '';
      const need = b.scrollWidth;
      // Wide newsletters shrink to fit, as on a phone.
      if (need > width + 2 && width > 0) {
        const z = Math.max(0.55, width / need);
        b.style.zoom = z;
        if (need * z > width + 2) doc.documentElement.style.overflowX = 'auto';
      }
    }
    const height = Math.ceil(b.getBoundingClientRect().height);
    if (height !== frame.clientHeight) frame.style.height = `${height}px`;
  };
  fit();
  const ro = new ResizeObserver(fit);
  ro.observe(doc.body);
  ro.observe(frame);
  for (const img of doc.images) {
    const broken = () => { if (!img.alt) img.style.visibility = 'hidden'; };
    if (img.complete && !img.naturalWidth) broken();
    img.addEventListener('load', fit);
    img.addEventListener('error', broken);
  }
  const linkAt = (e) => e.target.closest?.('a[href]')?.getAttribute('href');
  doc.addEventListener('click', (e) => {
    const href = linkAt(e);
    if (!href) return;
    e.preventDefault();
    if (!href.startsWith('#')) attempt('open_url', { url: href });
  });
  doc.addEventListener('auxclick', (e) => e.preventDefault());
  doc.addEventListener('keydown', onKey);
  doc.addEventListener('mousedown', () => document.dispatchEvent(new MouseEvent('mousedown')));
  doc.addEventListener('mouseover', (e) => {
    // Show where a link really goes.
    const a = e.target.closest?.('a[href]');
    if (a) a.title = a.getAttribute('href');
  });
  doc.addEventListener('contextmenu', (e) => {
    e.preventDefault();
    const r = frame.getBoundingClientRect();
    const text = String(doc.getSelection());
    const link = linkAt(e);
    const items = [];
    if (link) {
      items.push({ title: 'Open Link', run: () => attempt('open_url', { url: link }) },
        { title: 'Copy Link', run: () => navigator.clipboard.writeText(link.replace(/^mailto:/, '')) });
    }
    if (text.trim()) {
      items.push({ title: 'Copy', key: 'Ctrl+C', run: () => navigator.clipboard.writeText(text) },
        { title: `Search for “${text.trim().slice(0, 24)}”`, run: () => act.search(text.trim()) });
    }
    if (items.length) items.push('-');
    items.push({ title: 'Reply', icon: 'reply', run: () => act.reply(m) }, { title: 'Reply All', icon: 'replyall', run: () => act.replyAll(m) },
      { title: 'Forward', icon: 'forward', run: () => act.forward(m) });
    openMenu(items, r.left + e.clientX, r.top + e.clientY);
  });
}

/** In a conversation the quoted text is already on the screen, so fold it away. */
function foldQuotes(frame, doc, m) {
  if (!pane.classList.contains('conv') || /^(fwd?|wg|ilt|tr):/i.test(m.subject)) return;
  const q = doc.querySelector('.gmail_quote, blockquote');
  if (!q || !q.textContent.trim()) return;
  // Only when the sender wrote something above it.
  const before = doc.createRange();
  before.setStart(doc.body, 0);
  before.setEndBefore(q);
  if (!before.toString().trim()) return;
  // Text after the quote may be an answer written below it.
  const after = doc.createRange();
  after.setStartAfter(q);
  after.setEnd(doc.body, doc.body.childNodes.length);
  if (after.toString().trim()) return;
  q.style.setProperty('display', 'none', 'important');
  frame.after(h('button.more', {
    title: 'Show quoted text',
    onclick: (e) => { q.style.removeProperty('display'); e.currentTarget.remove(); },
  }, '•••'));
}

function files(m, list) {
  const box = h('div.files');
  if (list.length > 1) {
    const saveAll = async () => {
      const n = await attempt('save_all', { id: m.id });
      if (n) act.say(`${plural(n, 'file')} saved`);
    };
    box.append(h('div.all', null, `${plural(list.length, 'attachment')}, ${fileSize(list.reduce((n, a) => n + a.size, 0))}`, h('button.linkish', { onclick: saveAll }, 'Save All…')));
  }
  for (const a of list) {
    const save = async () => { if (await attempt('save_attachment', { id: m.id, index: a.index })) act.say('Saved'); };
    const open = () => attempt('open_attachment', { id: m.id, index: a.index });
    const picture = /^image\/(png|jpe?g|gif|webp|bmp)$/.test(a.mime) && a.size < 12e6;
    box.append(h('button.file', {
      title: `${a.name}\nDouble-click to open`,
      ondblclick: open,
      onkeydown: (e) => { if (e.key === 'Enter') { e.stopPropagation(); open(); } },
      oncontextmenu: (e) => {
        e.preventDefault();
        openMenu([{ title: 'Open', icon: 'file', run: open }, { title: 'Save As…', icon: 'download', run: save }], e.clientX, e.clientY);
      },
    }, picture ? h('img', { alt: '', loading: 'lazy', src: `${PARTS}/msg/${m.id}/part/${a.index}` }) : h('span', { html: icon(fileIcon(a.name, a.mime), 24) }),
    h('div', null, h('div.fn', null, a.name), h('div.fs', null, fileSize(a.size)))));
  }
  return box;
}

pane.addEventListener('scroll', () => pane.classList.toggle('scrolled', pane.scrollTop > 0), { passive: true });

/** Space scrolls the message, then moves on. Returns false when there was nothing left to scroll. */
export function pageDown(up) {
  const before = pane.scrollTop;
  const more = up ? before > 0 : before + pane.clientHeight < pane.scrollHeight - 2;
  pane.scrollBy({ top: (up ? -1 : 1) * (pane.clientHeight - 60), behavior: 'smooth' });
  return more;
}
