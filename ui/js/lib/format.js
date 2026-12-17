// Turning data into words.

const DAY = 86400;
const fmt = (o) => new Intl.DateTimeFormat('en-GB', o);
const H24 = fmt({ hour: '2-digit', minute: '2-digit', hourCycle: 'h23' });
const H12 = new Intl.DateTimeFormat('en-US', { hour: 'numeric', minute: '2-digit', hourCycle: 'h12' });
let time = H24;
/** English words, but the clock chosen in the Windows settings. */
export const useClock = (is24) => { time = is24 ? H24 : H12; };
const weekday = fmt({ weekday: 'long' });
const dayMonth = fmt({ day: 'numeric', month: 'short' });
const short = fmt({ day: '2-digit', month: '2-digit', year: '2-digit' });
const full = fmt({ weekday: 'long', day: 'numeric', month: 'long', year: 'numeric' });
const medium = fmt({ day: 'numeric', month: 'short', year: 'numeric' });

const midnight = (d) => new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime() / 1000;

/** The compact date in the message list. */
export function listDate(ts, now = Date.now() / 1000) {
  if (!ts) return '';
  const d = new Date(ts * 1000);
  const today = midnight(new Date(now * 1000));
  if (ts >= today && ts < today + DAY) return time.format(d);
  if (ts < today && ts >= today - DAY) return 'Yesterday';
  if (ts < today && ts >= today - 6 * DAY) return weekday.format(d);
  return d.getFullYear() === new Date(now * 1000).getFullYear() ? dayMonth.format(d) : short.format(d);
}

/** The date in the message header. */
export function headerDate(ts, now = Date.now() / 1000) {
  if (!ts) return '';
  const l = listDate(ts, now);
  const d = new Date(ts * 1000);
  if (l === 'Yesterday') return `Yesterday, ${time.format(d)}`;
  if (/^\d\d?:/.test(l)) return `Today, ${l}`;
  return `${medium.format(d)}, ${time.format(d)}`;
}

/** Used in "On …, X wrote:". */
export const quoteDate = (ts) => {
  const d = new Date(ts * 1000);
  return `${medium.format(d)}, at ${time.format(d)}`;
};

export const longDate = (ts) => {
  const d = new Date(ts * 1000);
  return `${full.format(d)} at ${time.format(d)}`;
};

export function fileSize(n) {
  if (n < 1000) return `${n} bytes`;
  const u = ['KB', 'MB', 'GB'];
  let i = -1;
  do { n /= 1000; i++; } while (n >= 999.5 && i < 2);
  return `${n < 10 && i > 0 ? n.toFixed(1) : Math.round(n)} ${u[i]}`;
}

export const count = (n) => n.toLocaleString('en-US');
export const plural = (n, one, many = one + 's') => `${count(n)} ${n === 1 ? one : many}`;

export function initials(name, email = '') {
  const clean = (name || '').replace(/["'()<>[\]]/g, '').trim();
  const words = clean.split(/[\s.,_-]+/).filter((w) => /[\p{L}\p{N}]/u.test(w));
  const first = (w) => [...w].find((c) => /[\p{L}\p{N}]/u.test(c)) || '';
  if (words.length === 0) return (first(email) || '?').toLocaleUpperCase();
  const l = first(words[0]) + (words.length > 1 ? first(words[words.length - 1]) : '');
  return l.toLocaleUpperCase();
}

/** A stable hue per person, so that a sender is recognised at a glance. */
export function hue(email) {
  let h = 2166136261;
  for (const c of (email || '').toLowerCase()) h = Math.imul(h ^ c.charCodeAt(0), 16777619);
  return [212, 190, 160, 265, 285, 325, 350, 18, 32, 230][(h >>> 0) % 10];
}

const MAP = { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' };
export const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => MAP[c]);

/** "Ann, Bob and 3 others" */
export function people(list, max = 3) {
  const n = list.map((a) => a.name || a.email);
  if (n.length <= max) return n.join(', ');
  return `${n.slice(0, max - 1).join(', ')} and ${n.length - max + 1} others`;
}

export function fileIcon(name, mime = '') {
  const e = (name.split('.').pop() || '').toLowerCase();
  if (mime.startsWith('image/')) return 'image';
  if (mime.startsWith('audio/')) return 'audio';
  if (mime.startsWith('video/')) return 'video';
  if (['pdf', 'doc', 'docx', 'txt', 'rtf', 'md'].includes(e)) return 'pdf';
  if (['xls', 'xlsx', 'csv'].includes(e)) return 'sheet';
  if (['zip', '7z', 'rar', 'gz', 'tar'].includes(e)) return 'zip';
  if (e === 'ics') return 'calendar';
  return 'file';
}
