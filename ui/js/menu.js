// Context and drop-down menus, usable with mouse and keyboard.
import { h, $ } from './api.js';
import { icon } from './icons.js';

let close = null;
export const closeMenu = () => close && close();

/** items: {title, icon, key, run, off} or '-' */
export function openMenu(items, x, y, { align = 'left' } = {}) {
  closeMenu();
  const back = document.activeElement;
  const app = $('#app');
  let at = -1;
  const els = [];
  const menu = h('div.menu', { role: 'menu', tabIndex: -1 });
  const mark = (i) => {
    if (els[at]) els[at].classList.remove('on');
    at = i;
    if (els[at]) { els[at].classList.add('on'); els[at].scrollIntoView({ block: 'nearest' }); }
  };
  const run = (it) => { close(); it.run(); };
  const usable = items.filter((i) => i !== '-' && !i.off);
  for (const it of items) {
    if (it === '-') { menu.append(h('hr')); continue; }
    const el = h(`div.mi${it.off ? '.off' : ''}`, {
      role: 'menuitem',
      html: it.icon ? icon(it.icon, 15) : '',
      onmouseenter: () => mark(it.off ? -1 : usable.indexOf(it)),
      onmouseup: (e) => { e.stopPropagation(); if (!it.off) run(it); },
    });
    el.append(h('span', null, it.title));
    if (it.sub) el.append(h('span.sub', null, it.sub));
    if (it.key) el.append(h('span.k', null, it.key));
    if (!it.off) els.push(el);
    menu.append(el);
  }
  const onKey = (e) => {
    const n = els.length;
    if (e.key === 'Escape') close();
    else if (e.key === 'ArrowDown' && n) mark((at + 1) % n);
    else if (e.key === 'ArrowUp' && n) mark((at - 1 + n) % n);
    else if (e.key === 'Enter' && usable[at]) run(usable[at]);
    else if (e.key.length === 1) {
      const i = usable.findIndex((u, j) => j > at && u.title.toLowerCase().startsWith(e.key.toLowerCase()));
      if (i >= 0) mark(i);
    }
    e.preventDefault();
    e.stopPropagation();
  };
  const outside = (e) => { if (!menu.contains(e.target)) close(); };
  close = () => {
    close = null;
    menu.remove();
    if (app) app.classList.remove('menuopen');
    document.removeEventListener('mousedown', outside, true);
    window.removeEventListener('blur', closeMenu);
    if (back && back.focus) back.focus({ preventScroll: true });
  };
  if (app && back && back.id === 'rows') app.classList.add('menuopen');
  menu.addEventListener('keydown', onKey);
  document.body.append(menu);
  const r = menu.getBoundingClientRect();
  const left = align === 'right' ? x - r.width : x;
  menu.style.left = `${Math.max(6, Math.min(left, innerWidth - r.width - 6))}px`;
  menu.style.top = `${Math.max(6, y + r.height > innerHeight - 6 ? Math.max(6, innerHeight - r.height - 6) : y)}px`;
  menu.focus();
  document.addEventListener('mousedown', outside, true);
  window.addEventListener('blur', closeMenu);
}

export const menuBelow = (el, items, o) => {
  const r = el.getBoundingClientRect();
  openMenu(items, o && o.align === 'right' ? r.right : r.left, r.bottom + 4, o);
};
