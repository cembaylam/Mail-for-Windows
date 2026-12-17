// The arithmetic of a list that only draws what is visible.

export const PAGE = 60;

/** Rows to draw, with a margin so that fast scrolling does not show gaps. */
export function visibleRange(scrollTop, height, rowHeight, total, margin = 8) {
  if (total <= 0 || rowHeight <= 0) return { start: 0, end: 0 };
  const start = Math.max(0, Math.min(total - 1, Math.floor(scrollTop / rowHeight)) - margin);
  const end = Math.min(total, Math.ceil((Math.max(0, scrollTop) + height) / rowHeight) + margin);
  return { start, end: Math.max(start, end) };
}

export function pagesFor(start, end) {
  const out = [];
  for (let p = Math.floor(start / PAGE); p * PAGE < end; p++) out.push(p);
  return out;
}

/** The scroll position that brings a row into view, or the current one if it is visible. */
export function scrollFor(index, rowHeight, scrollTop, height) {
  const top = index * rowHeight;
  if (top < scrollTop) return top;
  if (top + rowHeight > scrollTop + height) return top + rowHeight - height;
  return scrollTop;
}
