import * as F from '../ui/js/lib/format.js';
import { visibleRange, pagesFor, scrollFor, PAGE } from '../ui/js/lib/vlist.js';
import { Selection } from '../ui/js/lib/selection.js';
import { accountTree, withoutClosed, sumRole } from '../ui/js/lib/tree.js';
import { score, best } from '../ui/js/lib/fuzzy.js';
import { parseAddresses, isValid } from '../ui/js/lib/address.js';
import { mentionsAttachment, safeUrl } from '../ui/js/lib/check.js';

const at = (...a) => new Date(...a).getTime() / 1000;
const NOW = at(2026, 11, 17, 15, 0);

test('dates in the list', () => {
  assert.match(F.listDate(at(2026, 11, 17, 9, 5), NOW), /^0?9:05/);
  assert.equal(F.listDate(at(2026, 11, 16, 23, 59), NOW), 'Yesterday');
  assert.equal(F.listDate(at(2026, 11, 14, 12), NOW), 'Monday');
  assert.equal(F.listDate(at(2026, 10, 2), NOW), '2 Nov');
  assert.equal(F.listDate(at(2025, 10, 2), NOW), '02/11/25');
  assert.equal(F.listDate(at(2026, 11, 18, 1), NOW), '18 Dec', 'tomorrow is not a weekday in the past');
  assert.equal(F.listDate(0, NOW), '');
});

test('dates in the header', () => {
  assert.match(F.headerDate(at(2026, 11, 17, 9, 5), NOW), /^Today, 0?9:05/);
  assert.match(F.headerDate(at(2026, 11, 16, 9, 5), NOW), /^Yesterday, /);
  assert.match(F.headerDate(at(2025, 0, 2, 9, 5), NOW), /^2 Jan 2025, /);
  assert.match(F.quoteDate(at(2025, 0, 2, 9, 5)), /^2 Jan 2025, at 0?9:05/);
});

test('both clocks', () => {
  F.useClock(false);
  assert.equal(F.listDate(at(2026, 11, 17, 0, 5), NOW).replace(/\s/g, ' '), '12:05 AM');
  assert.equal(F.listDate(at(2026, 11, 17, 13, 5), NOW).replace(/\s/g, ' '), '1:05 PM');
  F.useClock(true);
  assert.equal(F.listDate(at(2026, 11, 17, 0, 5), NOW), '00:05');
});

test('file sizes', () => {
  assert.deepEqual([0, 999, 1000, 1500, 999600, 1234567, 25e6, 3e9].map(F.fileSize),
    ['0 bytes', '999 bytes', '1 KB', '2 KB', '1.0 MB', '1.2 MB', '25 MB', '3.0 GB']);
});

test('initials', () => {
  assert.equal(F.initials('Ann Lee'), 'AL');
  assert.equal(F.initials('"Doe, Jane"'), 'DJ');
  assert.equal(F.initials('GitHub'), 'G');
  assert.equal(F.initials('', 'zoe@x.com'), 'Z');
  assert.equal(F.initials('🎉 Party Team'), 'PT');
  assert.equal(F.initials('', ''), '?');
  assert.equal(F.initials('çağla şen'), 'ÇŞ');
});

test('colours are stable and ignore case', () => {
  assert.equal(F.hue('A@x.com'), F.hue('a@X.com'));
  assert.equal(typeof F.hue(''), 'number');
});

test('escaping', () => {
  assert.equal(F.esc('<a href="x">\'&'), '&lt;a href=&quot;x&quot;&gt;&#39;&amp;');
  assert.equal(F.esc(null), '');
});

test('people', () => {
  const p = (n) => Array.from({ length: n }, (_, i) => ({ name: `P${i}`, email: '' }));
  assert.equal(F.people(p(2)), 'P0, P1');
  assert.equal(F.people(p(5)), 'P0, P1 and 3 others');
  assert.equal(F.people([{ name: '', email: 'a@b.c' }]), 'a@b.c');
  assert.equal(F.plural(1, 'message'), '1 message');
  assert.equal(F.plural(1234, 'message'), '1,234 messages');
});

test('file icons', () => {
  assert.equal(F.fileIcon('a.PDF'), 'pdf');
  assert.equal(F.fileIcon('x', 'image/png'), 'image');
  assert.equal(F.fileIcon('noext'), 'file');
});

test('visible range', () => {
  assert.deepEqual(visibleRange(0, 500, 50, 1000, 2), { start: 0, end: 12 });
  assert.deepEqual(visibleRange(5000, 500, 50, 1000, 2), { start: 98, end: 112 });
  assert.deepEqual(visibleRange(1e9, 500, 50, 10, 2).end, 10);
  assert.deepEqual(visibleRange(-80, 500, 50, 1000, 0), { start: 0, end: 10 }, 'overscroll');
  assert.deepEqual(visibleRange(0, 500, 50, 0), { start: 0, end: 0 });
});

test('pages', () => {
  assert.deepEqual(pagesFor(0, 1), [0]);
  assert.deepEqual(pagesFor(PAGE - 1, PAGE + 1), [0, 1]);
  assert.deepEqual(pagesFor(0, PAGE), [0]);
  assert.deepEqual(pagesFor(0, 0), []);
});

test('scrolling a row into view', () => {
  assert.equal(scrollFor(0, 50, 200, 500), 0);
  assert.equal(scrollFor(5, 50, 200, 500), 200);
  assert.equal(scrollFor(20, 50, 0, 500), 550);
});

const row = (k) => ({ key: k, ids: [k * 10, k * 10 + 1] });

test('selection by mouse', () => {
  const s = new Selection();
  s.only(3, row(3));
  assert.equal(s.single(), 3);
  s.toggle(5, row(5));
  assert.equal(s.size, 2);
  assert.equal(s.single(), null);
  assert.deepEqual(s.ids(), [30, 31, 50, 51]);
  s.toggle(3, row(3));
  assert.equal(s.single(), 5);
});

test('range selection keeps its anchor', () => {
  const s = new Selection();
  s.only(3, row(3));
  assert.deepEqual(s.bounds(6), [3, 6]);
  s.range(6, [3, 4, 5, 6].map(row));
  assert.deepEqual(s.bounds(1), [1, 3]);
  s.range(1, [1, 2, 3].map(row));
  assert.deepEqual([...s.rows.keys()], [1, 2, 3]);
  assert.equal(s.focus, 1);
  const t = new Selection();
  assert.deepEqual(t.bounds(4), [4, 4]);
});

test('selection survives new mail', () => {
  const s = new Selection();
  s.only(0, row(7));
  s.update([[0, row(8)], [1, { key: 7, ids: [70, 71, 72] }]]);
  assert.equal(s.focus, 1);
  assert.deepEqual(s.ids(), [70, 71, 72]);
});

const f = (displayPath, role = 'other', o = {}) => ({ id: displayPath, displayPath, role, selectable: true, unread: 1, total: 2, ...o });

test('sidebar tree', () => {
  const t = accountTree([
    f('Trash', 'trash'), f('Work/Clients/ACME'), f('Work'), f('Inbox', 'inbox'), f('[Gmail]', 'other', { selectable: false }),
    f('[Gmail]/Label 10'), f('[Gmail]/Label 2'), f('[Gmail]/All Mail', 'archive', { holdsAll: true }), f('Inbox/Family'),
  ]);
  assert.deepEqual(t.map((n) => [n.title, n.depth]), [
    ['Inbox', 0], ['All Mail', 0], ['Trash', 0], ['Family', 0], ['Label 2', 0], ['Label 10', 0], ['Work', 0], ['Clients', 1], ['ACME', 2],
  ]);
  const clients = t.find((n) => n.title === 'Clients');
  assert.equal(clients.selectable, false, 'implied parents cannot be opened');
  assert.deepEqual(withoutClosed(t, new Set(['/Work'])).slice(-1)[0].title, 'Work');
  assert.equal(withoutClosed(t, new Set()).length, t.length);
  assert.equal(sumRole([f('a', 'inbox'), f('b', 'inbox')], 'inbox', 'unread'), 2);
});

test('palette matching', () => {
  assert.equal(score('xyz', 'Archive'), -1);
  assert.ok(score('arc', 'Archive') > score('arc', 'Mark as Read and Close'));
  const items = ['New Message', 'Mark as Read', 'Go to Archive', 'Archive', 'Go to Gönderilmiş'].map((title) => ({ title }));
  assert.equal(best('arch', items)[0].title, 'Archive');
  assert.equal(best('gardenh', ['Move to Garden House', 'Go to Garden House'].map((title) => ({ title })))[0].title, 'Go to Garden House');
  assert.equal(best('nm', items)[0].title, 'New Message');
  assert.equal(best('gonderil', items)[0].title, 'Go to Gönderilmiş');
  assert.deepEqual(best('', items, 2).map((i) => i.title), ['New Message', 'Mark as Read']);
});

test('addresses', () => {
  assert.deepEqual(parseAddresses('Ann <a@x.com>, "Doe, J" <j@x.com>; b@x.com'), [
    { name: 'Ann', email: 'a@x.com' }, { name: 'Doe, J', email: 'j@x.com' }, { name: '', email: 'b@x.com' },
  ]);
  for (const ok of ['a@b.co', 'x+y@sub.b.co', 'root@localhost']) assert.ok(isValid(ok), ok);
  for (const no of ['', 'a', 'a@', '@b', 'a b@c.d', 'a@b..c', 'a@.b', 'a@b.', 'a@b@c']) assert.ok(!isValid(no), no);
});

test('promised attachments', () => {
  for (const s of ['See the attached file', 'Attachment: x', 'Dosya ektedir.', 'ekte bulabilirsiniz', 'İlişikteki belge']) assert.ok(mentionsAttachment(s), s);
  for (const s of ['reattached', 'ekteydi bir şey', 'hello', 'bisiklet']) assert.ok(!mentionsAttachment(s), s);
});

test('safe links', () => {
  assert.equal(safeUrl(' https://x.com/a?b '), 'https://x.com/a?b');
  assert.equal(safeUrl('mailto:a@b.c'), 'mailto:a@b.c');
  for (const s of ['javascript:alert(1)', 'file:///c:/x', 'https://', 'https://a b', '']) assert.equal(safeUrl(s), '', s);
});
