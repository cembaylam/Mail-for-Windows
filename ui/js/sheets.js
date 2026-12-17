// Dialogs: welcome, accounts, settings, confirmation and the command palette.
import { h, call, attempt } from './api.js';
import { icon } from './icons.js';
import { S } from './state.js';
import { initials, hue } from './lib/format.js';
import { best } from './lib/fuzzy.js';
import { isValid } from './lib/address.js';

let top = null;
export const sheetOpen = () => !!top;
/** For when nothing inside the sheet has the keyboard focus. */
export const escape = () => { if (top && !top.locked) top.close(); };

function sheet(content, { cls = '', locked = false, onClose } = {}) {
  const back = document.activeElement;
  const veil = h('div.veil');
  const box = h(`div.sheet${cls}`, { role: 'dialog', tabIndex: -1 }, content);
  veil.append(box);
  const prev = top;
  const close = () => {
    if (!veil.isConnected) return;
    veil.remove();
    top = prev;
    back?.focus?.({ preventScroll: true });
    onClose?.();
  };
  if (!locked) veil.addEventListener('mousedown', (e) => { if (e.target === veil) close(); });
  veil.addEventListener('keydown', (e) => {
    e.stopPropagation();
    if (e.key === 'Escape' && !locked) close();
    if (e.key === 'Tab') {
      const f = [...box.querySelectorAll('button, input, select, textarea')].filter((x) => !x.disabled && x.offsetParent);
      const edge = e.shiftKey ? f[0] : f[f.length - 1];
      if (document.activeElement === edge) { e.preventDefault(); (e.shiftKey ? f[f.length - 1] : f[0])?.focus(); }
    }
  });
  document.body.append(veil);
  top = { close, locked };
  (box.querySelector('[data-focus]') || box).focus();
  return { box, close };
}

export function confirm(title, text, button) {
  return new Promise((done) => {
    let answer = false;
    const ok = h('button.btn.primary', { 'data-focus': '1', onclick: () => { answer = true; s.close(); } }, button);
    const s = sheet(h('div.in', null, h('h2', null, title), h('p', null, text),
      h('div.foot', null, h('button.btn', { onclick: () => s.close() }, 'Cancel'), ok)), { onClose: () => done(answer) });
    s.box.style.width = '410px';
  });
}

// ---- accounts ------------------------------------------------------------------------------

const PROVIDERS = [
  ['iCloud', 'Needs an app-specific password', 'you@icloud.com'],
  ['Google', 'Needs an app password', 'you@gmail.com'],
  ['Yahoo', 'Needs an app password', 'you@yahoo.com'],
  ['Other Mail Account…', 'IMAP', 'you@example.com'],
];

export function addAccount(welcome = false) {
  const pick = (example) => { s.close(); accountForm(null, { example, welcome }); };
  const s = sheet(h(`div.in${welcome ? '.welcome' : ''}`, null,
    welcome ? h('img', { src: 'icon.png', alt: '' }) : null,
    h('h2', null, welcome ? 'Welcome to Mail' : 'Add an Account'),
    h('p', null, 'Choose a mail account provider.'),
    h('div.providers', null, PROVIDERS.map(([name, note, example], i) => h('button', { 'data-focus': i === 0 ? '1' : null, onclick: () => pick(example) }, name, h('small', null, note)))),
    welcome ? null : h('div.foot', null, h('button.btn', { onclick: () => s.close() }, 'Cancel'))), { locked: welcome });
  s.box.style.width = '440px';
}

const opt = (label, control, note) => h('div.opt', null, h('div', null, label, note ? h('small', null, note) : null), control);

/** Adds an account, or edits one. */
export function accountForm(existing, { example = 'you@example.com', welcome = false } = {}) {
  let found = existing ? { ...existing, appPasswordUrl: '', unsupported: '' } : null;
  let servers = null;
  const input = (value, o = {}) => h('input.input.wide', { value: value ?? '', spellcheck: false, autocomplete: 'off', ...o });
  const name = input(existing?.fullName, { placeholder: 'Your name' });
  const email = input(existing?.email, { placeholder: example, type: 'email', disabled: !!existing });
  const label = input(existing?.label, { placeholder: 'Work, Private, …' });
  const pass = input('', { type: 'password', placeholder: existing ? 'Unchanged' : 'Password' });
  const sign = h('textarea.input.wide', { rows: 3, placeholder: 'Added below new messages', value: existing?.signature || '' });
  const hint = h('div.hint', { hidden: true });
  const err = h('div.err', { hidden: true });
  const more = h('div.group', { hidden: true });
  const go = h('button.btn.primary', { onclick: () => submit() }, existing ? 'Save' : 'Sign In');
  const moreBtn = h('button.linkish', { onclick: async () => { if (!more.hidden || (await lookUp())) more.hidden = !more.hidden; } }, 'Server Settings…');
  const say = (text) => { err.hidden = !text; err.textContent = text || ''; };

  const field = (value, set, o) => {
    const i = input(value, o);
    i.addEventListener('input', () => set(i.value.trim()));
    return i;
  };
  const security = (srv) => h('select.input', { style: 'width:auto;flex:1', onchange: (e) => { srv.security = e.target.value; } },
    [['tls', 'SSL/TLS'], ['starttls', 'STARTTLS'], ['none', 'None']].map(([v, t]) => h('option', { value: v, selected: srv.security.toLowerCase() === v }, t)));
  const drawServers = () => {
    servers = JSON.parse(JSON.stringify({ imap: found.imap, smtp: found.smtp, username: found.username }));
    const rows = [opt('User name', field(servers.username, (v) => { servers.username = v; }))];
    for (const [k, title] of [['imap', 'Incoming server (IMAP)'], ['smtp', 'Outgoing server (SMTP)']]) {
      const srv = servers[k];
      rows.push(opt(title, field(srv.host, (v) => { srv.host = v; })),
        opt('Port and security', h('div', { style: 'display:flex;gap:8px;width:320px;flex:none' }, field(srv.port, (v) => { srv.port = Number(v) || 0; }, { style: 'width:90px' }), security(srv))));
    }
    more.replaceChildren(...rows);
  };
  if (existing) drawServers();

  let asked = '';
  async function lookUp() {
    const address = email.value.trim();
    if (!isValid(address)) { say('Enter your full email address.'); email.focus(); return false; }
    if (existing || (found && asked === address)) return true;
    asked = address;
    try { found = await call('discover', { email: address }); } catch (e) { found = null; say(e.message); return false; }
    if (asked !== address) return false;
    showHint(found);
    drawServers();
    return true;
  }
  function showHint({ unsupported, appPasswordUrl: url }) {
    hint.hidden = !(unsupported || url);
    if (unsupported) hint.replaceChildren(unsupported);
    else if (url) {
      hint.replaceChildren('This provider does not accept your normal password in mail apps. Create an app password and paste it here. ',
        h('button.linkish', { onclick: () => attempt('open_url', { url }) }, 'Create app password…'));
    }
  }
  if (existing) call('discover', { email: existing.email }).then(showHint, () => {});
  email.addEventListener('change', () => { say(''); if (isValid(email.value.trim())) lookUp(); });

  async function submit() {
    say('');
    if (!(await lookUp())) return;
    if (!existing && !pass.value) { pass.focus(); return; }
    go.disabled = true;
    go.replaceChildren(h('div.spin'), 'Checking…');
    const address = email.value.trim();
    const fallback = address.split('@')[1].split('.')[0].replace(/^./, (c) => c.toUpperCase());
    const account = { id: existing?.id || 0, email: address, fullName: name.value.trim(), label: label.value.trim() || fallback, signature: sign.value, ...servers };
    try {
      await call('save_account', { account, password: pass.value || null });
      s.close();
    } catch (e) {
      say(e.message || String(e));
      go.disabled = false;
      go.replaceChildren(existing ? 'Save' : 'Sign In');
    }
  }
  const s = sheet(h('div.in', null, h('h2', null, existing ? existing.label : 'Sign In'),
    h('div.group', null, opt('Name', name), opt('Email address', email), opt('Password', pass)),
    hint,
    h('div.group', null, opt('Account label', label), existing ? opt('Signature', sign) : null),
    more, err,
    h('div.foot', null, moreBtn, h('div.sp'),
      h('button.btn', { onclick: () => { s.close(); if (welcome) addAccount(true); } }, welcome ? 'Back' : 'Cancel'), go)), { locked: welcome });
  s.box.addEventListener('keydown', (e) => { if (e.key === 'Enter' && e.target.tagName === 'INPUT' && !go.disabled) submit(); });
  (existing ? pass : name).focus();
}

// ---- settings ------------------------------------------------------------------------------

export function settings(tab = 'general') {
  const body = h('div.in', { style: 'padding-top:8px;min-height:430px' });
  const tabs = h('div.tabs');
  const set = (k, v) => { S.general = { ...S.general, [k]: v }; attempt('set_general', { general: S.general }); };
  const check = (k) => h('input.switch', { type: 'checkbox', checked: S.general[k], onchange: (e) => set(k, e.target.checked) });
  const choose = (k, list) => {
    const now = S.general[k];
    // A value typed into the settings file stays visible even if it is not one of ours.
    const all = list.some(([v]) => v === now) ? list : [...list, [now, String(now)]];
    return h('select.input', { onchange: (e) => set(k, typeof now === 'number' ? Number(e.target.value) : e.target.value) },
      all.map(([v, t]) => h('option', { value: String(v), selected: v === now }, t)));
  };
  const removeAccount = async (a) => {
    if (await confirm(`Remove “${a.label}”?`, 'Its messages are removed from this PC. They stay on the mail server.', 'Remove')) attempt('remove_account', { email: a.email });
  };
  const pages = {
    general: () => [
      h('div.group', null,
        opt('Appearance', choose('theme', [['system', 'Match Windows'], ['light', 'Light'], ['dark', 'Dark']])),
        opt('List preview', choose('previewLines', [[0, 'None'], [1, '1 line'], [2, '2 lines'], [3, '3 lines'], [4, '4 lines'], [5, '5 lines']])),
        opt('Organise by conversation', check('conversations'))),
      h('div.group', null,
        opt('Notifications', check('notifications'), 'For new messages in an inbox.'),
        opt('Load remote pictures', check('loadRemoteImages'), 'Senders can then see when and where you open a message.'),
        opt('Undo send', choose('undoSendSeconds', [[0, 'Off'], [5, '5 seconds'], [10, '10 seconds'], [20, '20 seconds'], [30, '30 seconds']]))),
      h('div.group', null,
        opt('Keep on this PC', choose('offlineDays', [[30, '1 month'], [90, '3 months'], [365, '1 year'], [1095, '3 years'], [0, 'Everything']]), 'Older messages are listed, and download when opened.'),
        opt('Check for mail every', choose('checkEveryMinutes', [[1, '1 minute'], [5, '5 minutes'], [15, '15 minutes'], [30, '30 minutes']]), 'New mail in an inbox arrives at once anyway.')),
      h('div.group', null, h('div.opt.btnrow', { onclick: () => attempt('open_settings_file') },
        h('div', null, 'Edit the Settings File', h('small', null, S.settingsPath)), h('span', { html: icon('file', 16) }))),
    ],
    accounts: () => [
      S.accounts.length ? h('div.group', null, S.accounts.map((a) => h('div.opt', null,
        h('div.avatar', { style: `--h:${hue(a.email)};flex:none` }, initials(a.label, a.email)),
        h('div', { style: 'flex:1;min-width:0' }, a.label, h('small', null, S.statuses[a.id]?.message || a.email)),
        h('button.btn', { onclick: () => { s.close(); accountForm(a); } }, 'Edit…'),
        h('button.btn.danger', { onclick: () => removeAccount(a) }, 'Remove')))) : null,
      h('div.foot', null, h('button.btn', { html: icon('plus', 15), onclick: () => { s.close(); addAccount(); } }, 'Add Account')),
    ],
  };
  const draw = () => {
    tabs.replaceChildren(...[['general', 'General', 'settings'], ['accounts', 'Accounts', 'user']].map(([k, t, i]) =>
      h(`button${k === tab ? '.on' : ''}`, { html: icon(i, 21), onclick: () => { tab = k; draw(); } }, t)));
    body.replaceChildren(...pages[tab]().filter(Boolean));
  };
  draw();
  const s = sheet([tabs, body], { onClose: () => window.removeEventListener('accounts-changed', draw) });
  window.addEventListener('accounts-changed', draw);
}

// ---- command palette -----------------------------------------------------------------------

export function palette(commands, searchFor) {
  let items = [];
  let at = 0;
  const input = h('input', { placeholder: 'Type a command, a mailbox, or words to search for', spellcheck: false, 'data-focus': '1' });
  const list = h('div.menu');
  const run = (i) => { s.close(); items[i]?.run(); };
  const mark = (i) => {
    list.children[at]?.classList.remove('on');
    at = i;
    list.children[at]?.classList.add('on');
    list.children[at]?.scrollIntoView({ block: 'nearest' });
  };
  const draw = () => {
    const q = input.value.trim();
    items = best(q, commands, 11);
    if (q) items.push({ title: `Search all mail for “${q}”`, icon: 'search', run: () => searchFor(q) });
    list.replaceChildren(...items.map((c, i) => h('div.mi', { html: icon(c.icon || 'chevron', 16), onmousemove: () => { if (at !== i) mark(i); }, onmousedown: (e) => { e.preventDefault(); run(i); } },
      h('span', null, c.title), c.sub ? h('span.sub', null, c.sub) : null, c.key ? h('span.k', null, c.key) : null)));
    mark(0);
  };
  input.addEventListener('input', draw);
  input.addEventListener('keydown', (e) => {
    const n = items.length;
    if (e.key === 'Enter') { e.preventDefault(); e.stopPropagation(); run(at); } else if (e.key === 'ArrowDown') { e.preventDefault(); mark((at + 1) % n); } else if (e.key === 'ArrowUp') { e.preventDefault(); mark((at - 1 + n) % n); }
  });
  const s = sheet([input, list], { cls: '.palette' });
  draw();
}
