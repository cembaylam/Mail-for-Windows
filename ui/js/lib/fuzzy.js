// Matching for the command palette: letters in order, rewarding word starts and runs.

const plain = (s) => s.toLocaleLowerCase('en').replace(/ı/g, 'i').normalize('NFD').replace(/[\u0300-\u036f]/g, '');

/** A score, or -1 if it does not match. */
export function score(query, text) {
  const q = plain(query).replace(/\s+/g, '');
  const t = plain(text);
  if (!q) return 0;
  // The first possible start is not always the best one: "gar" in "Go to Garden".
  let top = -1;
  for (let i = t.indexOf(q[0]); i >= 0; i = t.indexOf(q[0], i + 1)) top = Math.max(top, from(q, t, i));
  if (top < 0) return -1;
  const whole = t.indexOf(plain(query).trim());
  if (whole >= 0) top += whole === 0 ? 20 : 12;
  return Math.max(0, top - t.length * 0.05);
}

function from(q, t, first) {
  let total = 0;
  let at = first - 1;
  for (const c of q) {
    const next = t.indexOf(c, at + 1);
    if (next < 0) return -1;
    const start = next === 0 || /[\s/›:._-]/.test(t[next - 1]);
    total += next === at + 1 ? 6 : start ? 8 : 1;
    total -= Math.min(3, (next - at - 1) * 0.2);
    at = next;
  }
  return Math.max(0, total);
}

export function best(query, items, max = 12) {
  return items
    .map((item, i) => ({ item, i, s: score(query, item.title) }))
    .filter((x) => x.s >= 0)
    .sort((a, b) => b.s - a.s || a.i - b.i)
    .slice(0, max)
    .map((x) => x.item);
}
