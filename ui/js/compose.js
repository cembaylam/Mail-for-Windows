// The window for writing a message.
import { $, h, call, attempt, toast, fail, on, thisWindow, thisWebview } from './api.js';
import { icon } from './icons.js';
import { menuBelow, openMenu } from './menu.js';
import { esc, fileIcon, fileSize } from './lib/format.js';
import { parseAddresses, isValid } from './lib/address.js';
import { mentionsAttachment, safeUrl } from './lib/check.js';

const win = thisWindow();
const id = new URLSearchParams(location.search).get('draft');
let draft;
let accounts = [];
let general = {};
let doc; // the document being written
let dirty = false;
let leaving = false;

// ---- recipients ----------------------------------------------------------------------------
class People {
  constructor(label) {
    this.list = [];
    this.input = h('input', { spellcheck: false, 'aria-label': label });
    this.tokens = h('div.tokens', { onmousedown: (e) => { if (e.target === this.tokens) { e.preventDefault(); this.input.focus(); } } }, this.input);
    this.el = h('div.line', null, h('label', null, `${label}:`), this.tokens);
    this.menu = null;
    this.found = [];
    this.at = 0;
    this.asked = 0;
    this.input.addEventListener('input', () => this.typed());
    this.input.addEventListener('blur', () => { this.commit(); this.hide(); });
    this.input.addEventListener('keydown', (e) => this.key(e));
    this.input.addEventListener('paste', (e) => {
      const text = e.clipboardData.getData('text/plain');
      if (/[@].*[,;\n]/s.test(text)) { e.preventDefault(); this.add(parseAddresses(text)); }
    });
  }

  set(list) { this.list = list.slice(); this.draw(); }

  add(list) {
    for (const a of list) if (!this.list.some((b) => b.email.toLowerCase() === a.email.toLowerCase())) this.list.push(a);
    this.draw();
    touched();
  }

  draw() {
    const els = this.list.map((a, i) => {
      const t = h(`span.token${isValid(a.email) ? '' : '.bad'}`, { title: isValid(a.email) ? a.email : `${a.email} is not a valid address`, tabIndex: -1 }, a.name || a.email);
      t.addEventListener('dblclick', () => { this.list.splice(i, 1); this.draw(); this.input.value = a.name ? `${a.name} <${a.email}>` : a.email; this.input.focus(); });
      t.addEventListener('contextmenu', (e) => {
        e.preventDefault();
        openMenu([{ title: 'Copy Address', run: () => navigator.clipboard.writeText(a.email) }, { title: 'Remove', run: () => { this.list.splice(i, 1); this.draw(); touched(); } }], e.clientX, e.clientY);
      });
      t.addEventListener('keydown', (e) => {
        if (e.key !== 'Backspace' && e.key !== 'Delete') return;
        this.list.splice(i, 1);
        this.draw();
        this.input.focus();
        touched();
      });
      return t;
    });
    this.tokens.replaceChildren(...els, this.input);
    updateSend();
  }

  async typed() {
    const text = this.input.value;
    if (/[,;]\s*$/.test(text) && !/^"[^"]*$/.test(text)) { this.commit(); this.hide(); return; }
    updateSend();
    const n = ++this.asked;
    if (!text.trim()) { this.hide(); return; }
    const found = await call('contacts', { text: text.trim() }).catch(() => []);
    if (n !== this.asked || document.activeElement !== this.input) return;
    this.found = found.filter((a) => !this.list.some((b) => b.email === a.email));
    this.at = 0;
    this.show();
  }

  show() {
    this.hide();
    if (!this.found.length) return;
    this.menu = h('div.menu', null, this.found.map((a, i) => h(`div.mi${i === this.at ? '.on' : ''}`, { onmousedown: (e) => { e.preventDefault(); this.pick(i); } },
      h('span', null, a.name || a.email), a.name ? h('span.sub', null, a.email) : null)));
    const r = this.input.getBoundingClientRect();
    this.menu.style.cssText = `left:${Math.min(r.left - 8, innerWidth - 330)}px;top:${r.bottom + 5}px;max-width:340px`;
    document.body.append(this.menu);
  }

  hide() { this.menu?.remove(); this.menu = null; }

  pick(i) {
    const a = this.found[i];
    this.input.value = '';
    this.asked++;
    this.hide();
    this.add([a]);
    this.input.focus();
  }

  commit() {
    const list = parseAddresses(this.input.value);
    this.input.value = '';
    this.asked++;
    if (list.length) this.add(list);
  }

  key(e) {
    if (this.menu && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) {
      e.preventDefault();
      this.at = (this.at + (e.key === 'ArrowDown' ? 1 : -1) + this.found.length) % this.found.length;
      this.show();
    } else if (this.menu && (e.key === 'Enter' || e.key === 'Tab')) {
      e.preventDefault();
      this.pick(this.at);
    } else if (e.key === 'Escape' && this.menu) {
      e.stopPropagation();
      this.hide();
    } else if (e.key === 'Enter') {
      e.preventDefault();
      if (this.input.value) this.commit();
    } else if (e.key === 'Backspace' && !this.input.value && this.list.length) {
      this.list.pop();
      this.draw();
      this.input.focus();
      touched();
    }
  }
}

const to = new People('To');
const cc = new People('Cc');
const bcc = new People('Bcc');
const subject = h('input', { 'aria-label': 'Subject' });
const from = h('select', { 'aria-label': 'From' });
const fromLine = h('div.line', null, h('label', null, 'From:'), from);
const files = h('div.files');

// ---- saving and leaving --------------------------------------------------------------------
let saveTimer;
function touched() {
  dirty = true;
  clearTimeout(saveTimer);
  // Survives a crash or a power cut; the Drafts mailbox gets it when the window closes.
  saveTimer = setTimeout(() => { if (!leaving) call('save_draft', { draft: collect() }).catch(fail); }, 900);
}

function collect() {
  return { ...draft, accountId: Number(from.value), to: to.list, cc: cc.list, bcc: bcc.list, subject: subject.value.trim(), html: doc.body.innerHTML };
}

function ask(title, text, buttons) {
  return new Promise((done) => {
    const end = (v) => { veil.remove(); done(v); };
    const veil = h('div.veil', { onkeydown: (e) => { e.stopPropagation(); if (e.key === 'Escape') end(null); } }, h('div.sheet', { role: 'alertdialog' }, h('div.in', null, h('h2', null, title), h('p', null, text),
      h('div.foot', null, buttons.map(([t, v, cls, side]) => [h(`button.btn${cls || ''}`, { onclick: () => end(v) }, t), side ? h('div.sp') : null])))));
    document.body.append(veil);
    veil.querySelector('.primary').focus();
  });
}

async function leave(how) {
  leaving = true;
  clearTimeout(saveTimer);
  const d = collect();
  try {
    if (how === 'keep') await call('keep_draft', { draft: d });
    else await call('discard_draft', { draft: d, deleteStored: how === 'delete' });
  } catch (e) {
    leaving = false;
    fail(e);
    return;
  }
  win.destroy();
}

let asking = false;
async function closeWindow() {
  if (leaving || asking) return;
  [to, cc, bcc].forEach((p) => p.commit());
  if (!dirty) { leave('untouched'); return; }
  asking = true;
  const a = await ask('Save this message as a draft?', 'You can continue writing later from the Drafts mailbox.', [['Don’t Save', 'delete', '.danger', true], ['Cancel', null], ['Save', 'keep', '.primary']]);
  asking = false;
  if (a) leave(a === 'delete' && draft.source ? 'untouched' : a);
}

// ---- sending -------------------------------------------------------------------------------
const recipients = () => [...to.list, ...cc.list, ...bcc.list];
function updateSend() {
  $('#send').disabled = leaving || !(recipients().length || [to, cc, bcc].some((p) => p.input.value.trim()));
}

/** What the sender typed, without quoted text and signature. */
function ownText() {
  const c = doc.body.cloneNode(true);
  c.querySelectorAll('blockquote, .signature').forEach((e) => e.remove());
  return c.textContent;
}

async function send() {
  if (leaving || asking) return;
  [to, cc, bcc].forEach((p) => p.commit());
  const bad = recipients().find((a) => !isValid(a.email));
  if (bad) { toast(`“${bad.email}” is not a valid email address.`, { bad: true }); return; }
  if (!recipients().length) { to.input.focus(); return; }
  asking = true;
  let ok = true;
  if (!subject.value.trim()) ok = await ask('Send without a subject?', 'This message has no subject.', [['Cancel', null], ['Send Anyway', true, '.primary']]);
  if (ok && !draft.files.length && mentionsAttachment(`${subject.value}\n${ownText()}`) && !draft.inReplyTo) {
    ok = await ask('Send without an attachment?', 'Your message mentions an attachment, but nothing is attached.', [['Cancel', null], ['Send Anyway', true, '.primary']]);
  }
  asking = false;
  if (!ok) return;
  leaving = true;
  updateSend();
  clearTimeout(saveTimer);
  try {
    const out = await call('send', { draft: collect() });
    await window.__TAURI__.event.emit('sending', { id: out, seconds: general.undoSendSeconds });
    win.destroy();
  } catch (e) {
    leaving = false;
    updateSend();
    fail(e);
  }
}

// ---- attachments ---------------------------------------------------------------------------
function drawFiles() {
  files.replaceChildren(...draft.files.map((f) => h('div.file', { title: f.name },
    /^image\/(png|jpe?g|gif|webp)$/.test(f.mime) ? h('img', { alt: '', src: `http://mail.localhost/file/${f.id}` }) : h('span', { html: icon(fileIcon(f.name, f.mime), 24) }),
    h('div', null, h('div.fn', null, f.name), h('div.fs', null, fileSize(f.size))),
    h('button.x', { title: 'Remove', html: icon('close', 12), onclick: () => { draft.files = draft.files.filter((x) => x !== f); drawFiles(); touched(); } }))));
  files.hidden = !draft.files.length;
}
function attached(list) {
  if (!list?.length) return;
  draft.files.push(...list);
  drawFiles();
  touched();
  const total = draft.files.reduce((n, f) => n + f.size, 0);
  if (total > 18e6) toast(`The attachments are ${fileSize(total)}. Many mail servers refuse messages this large.`, { ms: 6000 });
}

async function insertImage(file) {
  const url = await attempt('add_image', { draft: draft.id, mime: file.type, data: [...new Uint8Array(await file.arrayBuffer())] });
  if (url) cmd('insertHTML', `<img src="${esc(url)}" style="max-width:100%">`);
}

// ---- the text ------------------------------------------------------------------------------
function cmd(name, value) {
  $('#editor').contentWindow.focus();
  doc.execCommand(name, false, value);
  touched();
  showState();
}

const KEEP = new Set(['A', 'B', 'STRONG', 'I', 'EM', 'U', 'S', 'STRIKE', 'DEL', 'BR', 'P', 'DIV', 'UL', 'OL', 'LI', 'BLOCKQUOTE', 'PRE', 'CODE', 'TABLE', 'THEAD', 'TBODY', 'TR', 'TD', 'TH', 'H1', 'H2', 'H3', 'H4', 'SUB', 'SUP', 'HR']);
const DROP = new Set(['STYLE', 'SCRIPT', 'META', 'LINK', 'TITLE', 'HEAD', 'IMG', 'OBJECT', 'IFRAME', 'SVG', 'TEMPLATE', 'FORM', 'INPUT', 'BUTTON']);
/** Pasted text keeps its structure, but not the fonts and colours of where it came from. */
function cleanPaste(html) {
  const src = new DOMParser().parseFromString(html, 'text/html').body;
  const walk = (n) => {
    if (n.nodeType === 3) return esc(n.data);
    if (n.nodeType !== 1 || DROP.has(n.tagName)) return '';
    const inner = [...n.childNodes].map(walk).join('');
    if (!KEEP.has(n.tagName)) return inner;
    const t = n.tagName.toLowerCase();
    if (t === 'br' || t === 'hr') return `<${t}>`;
    const href = t === 'a' && safeUrl(n.getAttribute('href') || '');
    if (t === 'a') return href ? `<a href="${esc(href)}">${inner}</a>` : inner;
    return `<${t}>${inner}</${t}>`;
  };
  return [...src.childNodes].map(walk).join('');
}

const STYLE = `
@font-face { font-family: Inter; src: url(http://tauri.localhost/fonts/InterVariable.woff2) format("woff2"); font-weight: 100 900; }
html { height: 100%; } body { margin: 0; min-height: 100%; box-sizing: border-box; padding: 14px 20px 30px; outline: none; overflow-wrap: break-word;
  font: 14px/1.5 Inter, "Segoe UI Variable Text", "Segoe UI", sans-serif; letter-spacing: -.006em; color: #1d1d1f; caret-color: #0a6cff; -webkit-font-smoothing: antialiased; }
blockquote { margin: 6px 0 6px 0; padding: 0 0 0 12px; border-left: 2px solid #5b6cf0; color: #5b6cf0; } blockquote blockquote { border-color: #2f9e62; color: #2f9e62; }
img { max-width: 100%; } a { color: #0a6cff; } p { margin: 0 0 .8em; } .signature { color: #6b6b70; }
::-webkit-scrollbar { width: 12px; } ::-webkit-scrollbar-thumb { background: rgba(128,128,134,.42); border: 3px solid transparent; border-radius: 8px; background-clip: content-box; }
@media (prefers-color-scheme: dark) { body { color: #f2f2f4; caret-color: #58a6ff; } a { color: #58a6ff; } .signature { color: #a3a3a9; }
  blockquote { border-color: #8f9bff; color: #a3adff; } blockquote blockquote { border-color: #5fce93; color: #7bdba8; } }`;

function openEditor(html) {
  return new Promise((done) => {
    const frame = $('#editor');
    frame.addEventListener('load', () => {
      doc = frame.contentDocument;
      doc.body.innerHTML = html; // no script can run in this frame
      doc.body.contentEditable = 'true';
      doc.body.spellcheck = true;
      doc.execCommand('defaultParagraphSeparator', false, 'div');
      doc.execCommand('styleWithCSS', false, false);
      doc.addEventListener('input', touched);
      doc.addEventListener('selectionchange', showState);
      doc.addEventListener('keydown', key);
      doc.addEventListener('mousedown', () => document.dispatchEvent(new MouseEvent('mousedown')));
      doc.addEventListener('click', (e) => {
        const a = e.target.closest?.('a[href]');
        if (a) { e.preventDefault(); if (e.ctrlKey) attempt('open_url', { url: a.getAttribute('href') }); }
      });
      doc.addEventListener('paste', (e) => {
        const image = [...e.clipboardData.files].find((f) => f.type.startsWith('image/'));
        const rich = e.clipboardData.getData('text/html');
        const text = e.clipboardData.getData('text/plain');
        if (image && !text) { e.preventDefault(); insertImage(image); } else if (rich) { e.preventDefault(); cmd('insertHTML', cleanPaste(rich)); }
      });
      done();
    }, { once: true });
    frame.srcdoc = `<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src http://mail.localhost data:; style-src 'unsafe-inline'; font-src http://tauri.localhost"><style>${STYLE}</style></head><body></body></html>`;
  });
}

const FORMATS = [['bold', 'Bold (Ctrl+B)'], ['italic', 'Italic (Ctrl+I)'], ['underline', 'Underline (Ctrl+U)'], ['strikeThrough', 'Strikethrough', 'strike'], null,
  ['insertUnorderedList', 'Bulleted List', 'ul'], ['insertOrderedList', 'Numbered List', 'ol'], ['quote', 'Quote'], null, ['link', 'Add Link'], ['clear', 'Remove Formatting']];
function runFormat(name) {
  if (name === 'quote') cmd(doc.queryCommandValue('formatBlock') === 'blockquote' ? 'outdent' : 'formatBlock', 'blockquote');
  else if (name === 'clear') { cmd('removeFormat'); cmd('unlink'); } else if (name === 'link') addLink();
  else cmd(name);
}
function showState() {
  for (const b of document.querySelectorAll('#format [data-cmd]')) {
    let onNow = false;
    try { onNow = doc.queryCommandState(b.dataset.cmd); } catch (e) { /* not a state */ }
    b.classList.toggle('on', onNow);
  }
}
async function addLink() {
  const s = doc.getSelection();
  const range = s.rangeCount ? s.getRangeAt(0).cloneRange() : null;
  const input = h('input.input', { placeholder: 'https://', style: 'margin-top:12px' });
  const answer = ask('Add a Link', '', [['Cancel', null], ['Add', true, '.primary']]);
  $('.sheet p').replaceWith(input);
  input.focus();
  input.addEventListener('keydown', (e) => { if (e.key === 'Enter') $('.sheet .primary').click(); });
  if (!(await answer)) return;
  const url = safeUrl(/^[a-z]+:/i.test(input.value.trim()) ? input.value.trim() : `https://${input.value.trim()}`);
  if (!url || url === 'https://') return;
  $('#editor').contentWindow.focus();
  if (range) { s.removeAllRanges(); s.addRange(range); }
  if (s.isCollapsed) cmd('insertHTML', `<a href="${esc(url)}">${esc(input.value.trim())}</a>`);
  else cmd('createLink', url);
}

// ---- keyboard and start --------------------------------------------------------------------
function key(e) {
  if (e.defaultPrevented || $('.veil')) return;
  const k = e.key.toLowerCase();
  if (e.ctrlKey && e.key === 'Enter') { e.preventDefault(); send(); } else if (e.key === 'Escape' || (e.ctrlKey && k === 'w')) { e.preventDefault(); closeWindow(); } else if (e.ctrlKey && k === 's') {
    e.preventDefault();
    call('save_draft', { draft: collect() }).then(() => toast('Draft saved'), fail);
  } else if (e.ctrlKey && k === 'k') { e.preventDefault(); addLink(); } else if (e.ctrlKey && e.shiftKey && k === 'a') { e.preventDefault(); pick(); } else if ((e.ctrlKey && /^[rpjgfn]$/.test(k)) || e.key === 'F5' || e.key === 'F7') e.preventDefault();
}
const pick = async () => attached(await attempt('pick_files', { draft: draft.id }));

function showCopies(all) {
  cc.el.hidden = !(all || cc.list.length);
  bcc.el.hidden = !(all || bcc.list.length);
  $('#copies').hidden = !cc.el.hidden && !bcc.el.hidden;
}

async function start() {
  const tool = (ic, title, run, o = {}) => h('button.tool', { title, html: icon(ic, 18), onmousedown: (e) => e.preventDefault(), onclick: run, ...o });
  $('#bar').append(
    h('button.tool.send', { id: 'send', title: 'Send (Ctrl+Enter)', disabled: true, html: icon('sent', 17), onclick: send }, 'Send'),
    h('div.sp'),
    tool('clip', 'Attach Files (Ctrl+Shift+A)', pick),
    tool('font', 'Formatting', (e) => { const f = $('#format'); f.hidden = !f.hidden; e.currentTarget.classList.toggle('on', !f.hidden); localStorage.setItem('format', f.hidden ? '' : '1'); }, { id: 'fmt' }),
    tool('trash', 'Discard', async () => { if (!dirty || await ask('Discard this message?', 'What you have written will be lost.', [['Cancel', null], ['Discard', true, '.primary']])) leave('delete'); }));
  $('#format').append(...FORMATS.map((f) => (f ? h('button.tool', { title: f[1], html: icon(f[2] || f[0], 16), 'data-cmd': f[0], onmousedown: (e) => e.preventDefault(), onclick: () => runFormat(f[0]) }) : h('div.gap'))),
    h('button.tool', { title: 'Text Size', onmousedown: (e) => e.preventDefault(), onclick: (e) => menuBelow(e.currentTarget, [['Small', 2], ['Normal', 3], ['Large', 5], ['Huge', 6]].map(([t, n]) => ({ title: t, run: () => cmd('fontSize', n) }))) }, 'Size'));
  if (localStorage.getItem('format')) { $('#format').hidden = false; $('#fmt').classList.add('on'); }

  const [b, d] = await Promise.all([call('bootstrap'), call('load_draft', { id })]);
  ({ accounts, general } = b);
  draft = d;
  await openEditor(draft.html);
  to.set(draft.to);
  cc.set(draft.cc);
  bcc.set(draft.bcc);
  subject.value = draft.subject;
  from.append(...accounts.map((a) => h('option', { value: String(a.id), selected: a.id === draft.accountId }, a.fullName ? `${a.fullName} – ${a.email}` : a.email)));
  fromLine.hidden = accounts.length < 2;
  to.el.append(h('button.linkish', { id: 'copies', onclick: () => { showCopies(true); cc.input.focus(); } }, 'Cc/Bcc'));
  $('#head').append(to.el, cc.el, bcc.el, h('div.line', null, h('label', null, 'Subject:'), subject), fromLine);
  $('#attached').append(files);
  showCopies(false);
  drawFiles();
  updateSend();
  subject.addEventListener('input', () => { touched(); win.setTitle(subject.value.trim() || 'New Message'); });
  subject.addEventListener('keydown', (e) => { if (e.key === 'Enter' && !e.ctrlKey) { e.preventDefault(); $('#editor').contentWindow.focus(); doc.body.focus(); } });
  from.addEventListener('change', () => {
    const s = doc.querySelector('.signature');
    const sig = accounts.find((a) => a.id === Number(from.value))?.signature || '';
    const html = sig.includes('<') ? sig : esc(sig).replace(/\n/g, '<br>');
    if (s) s.innerHTML = html;
    touched();
  });
  document.addEventListener('keydown', key);
  document.addEventListener('contextmenu', (e) => { if (!e.target.closest('input')) e.preventDefault(); });
  win.onCloseRequested((e) => { e.preventDefault(); closeWindow(); });
  thisWebview().onDragDropEvent(async ({ payload: p }) => {
    document.body.classList.toggle('dropping', p.type === 'enter' || p.type === 'over');
    if (p.type === 'drop' && p.paths?.length) attached(await attempt('add_files', { draft: draft.id, paths: p.paths }));
  });
  on('mail', async (e) => { if (e.type === 'settings') general = (await call('bootstrap')).general; });
  await call('ready');
  if (draft.to.length) {
    $('#editor').contentWindow.focus();
    doc.body.focus();
    doc.getSelection().setPosition(doc.body, 0);
  } else to.input.focus();
}
window.draft = { collect, to, send, closeWindow, cleanPaste, isDirty: () => dirty }; // used by the window tests
start().catch(async (e) => { fail(e); await call('ready'); });
