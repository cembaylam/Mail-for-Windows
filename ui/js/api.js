// The bridge to Rust, plus the few helpers every module needs.

const T = window.__TAURI__;

export const call = (name, args) => T.core.invoke(name, args);
export const on = (event, fn) => T.event.listen(event, (e) => fn(e.payload));
export const thisWindow = () => T.window.getCurrentWindow();
export const thisWebview = () => T.webview.getCurrentWebview();

export const $ = (sel, root = document) => root.querySelector(sel);

/** h('div.cls#id', {title: 'x', onclick: f}, child, …) – children are always text or nodes. */
export function h(spec, props, ...children) {
  const [, tag, rest] = spec.match(/^([a-z0-9]*)(.*)$/i);
  const el = document.createElement(tag || 'div');
  for (const m of rest.matchAll(/([.#])([\w-]+)/g)) {
    if (m[1] === '.') el.classList.add(m[2]);
    else el.id = m[2];
  }
  for (const [k, v] of Object.entries(props || {})) {
    if (v === undefined || v === null || v === false) continue;
    if (k.startsWith('on')) el.addEventListener(k.slice(2), v);
    else if (k === 'html') el.innerHTML = v; // only ever used with our own icons
    else if (k === 'style') el.style.cssText = v;
    else if (k in el && k !== 'list') el[k] = v;
    else el.setAttribute(k, v);
  }
  el.append(...children.flat(Infinity).filter((c) => c !== null && c !== undefined && c !== false));
  return el;
}

let toastTimer;
/** A short message at the bottom, optionally with something to do about it. */
export function toast(text, { action, run, bad, ms } = {}) {
  const t = $('#toast');
  clearTimeout(toastTimer);
  t.replaceChildren(h('span', null, text));
  t.classList.toggle('bad', !!bad);
  const hide = () => t.classList.remove('show');
  if (action) t.append(h('button', { onclick: () => { hide(); run(); } }, action));
  t.classList.add('show');
  toastTimer = setTimeout(hide, ms || (bad ? 7000 : action ? 6000 : 2600));
  return hide;
}

export const fail = (e) => toast((e && e.message) || String(e), { bad: true });

/** Runs a command and shows what went wrong, if anything. Resolves to undefined on failure. */
export async function attempt(name, args) {
  try {
    const r = await call(name, args);
    return r === null ? true : r;
  } catch (e) {
    fail(e);
    return undefined;
  }
}
