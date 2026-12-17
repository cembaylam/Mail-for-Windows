// Selecting rows the way Windows and macOS both do: click, Ctrl+click, Shift+click, arrows.
// Rows are identified by key, because new mail shifts positions all the time.

export class Selection {
  constructor() {
    this.clear();
  }

  clear() {
    this.rows = new Map(); // key -> message ids
    this.anchor = -1;
    this.focus = -1;
  }

  get size() { return this.rows.size; }
  has(key) { return this.rows.has(key); }
  ids() { return [...new Set([...this.rows.values()].flat())]; }
  /** The only selected key, or null. */
  single() { return this.rows.size === 1 ? this.rows.keys().next().value : null; }

  only(index, row) {
    this.rows = new Map([[row.key, row.ids]]);
    this.anchor = this.focus = index;
  }

  toggle(index, row) {
    if (this.rows.has(row.key)) this.rows.delete(row.key);
    else this.rows.set(row.key, row.ids);
    this.anchor = this.focus = index;
  }

  /** Selects from the anchor to `index`; `rows` are those rows in order. */
  range(index, rows) {
    if (this.anchor < 0) this.anchor = index;
    this.rows = new Map(rows.map((r) => [r.key, r.ids]));
    this.focus = index;
  }

  bounds(index) {
    const a = this.anchor < 0 ? index : this.anchor;
    return [Math.min(a, index), Math.max(a, index)];
  }

  /** After a reload: refresh ids and positions from the rows that are known. */
  update(entries) {
    for (const [index, row] of entries) {
      if (!this.rows.has(row.key)) continue;
      this.rows.set(row.key, row.ids);
      if (this.rows.size === 1) this.anchor = this.focus = index;
    }
  }
}
