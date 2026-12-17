// The order and nesting of mailboxes in the sidebar.

const ORDER = ['inbox', 'drafts', 'sent', 'archive', 'junk', 'trash'];

/** Mailboxes of one account as a flat list with depth, special ones first. */
export function accountTree(folders) {
  const special = [];
  const root = { children: new Map() };
  for (const f of folders) {
    if (ORDER.includes(f.role)) {
      special.push({ ...f, depth: 0, children: false, title: specialName(f) });
      continue;
    }
    let path = f.displayPath.split('/').filter(Boolean);
    // Gmail's container is an implementation detail, and "Inbox/…" only repeats the obvious.
    if (/^\[(gmail|google mail)\]$/i.test(path[0] || '') || /^inbox$/i.test(path[0] || '')) path = path.slice(1);
    if (!path.length) continue;
    let node = root;
    for (const part of path) {
      if (!node.children.has(part)) node.children.set(part, { title: part, children: new Map() });
      node = node.children.get(part);
    }
    node.folder = f;
  }
  special.sort((a, b) => ORDER.indexOf(a.role) - ORDER.indexOf(b.role));
  const out = [...special];
  const walk = (node, depth, prefix) => {
    const kids = [...node.children.values()].sort((a, b) => a.title.localeCompare(b.title, undefined, { numeric: true }));
    for (const k of kids) {
      const key = `${prefix}/${k.title}`;
      const f = k.folder || { id: null, selectable: false, unread: 0, total: 0, role: 'other' };
      out.push({ ...f, title: k.title, depth, path: key, children: k.children.size > 0 });
      walk(k, depth + 1, key);
    }
  };
  walk(root, 0, '');
  return out;
}

function specialName(f) {
  return { inbox: 'Inbox', drafts: 'Drafts', sent: 'Sent', archive: f.holdsAll ? 'All Mail' : 'Archive', junk: 'Junk', trash: 'Trash' }[f.role];
}

/** Leaves out everything below a closed mailbox. */
export function withoutClosed(tree, closed) {
  const out = [];
  let hideBelow = Infinity;
  for (const n of tree) {
    if (n.depth > hideBelow) continue;
    hideBelow = Infinity;
    out.push(n);
    if (n.children && closed.has(n.path)) hideBelow = n.depth;
  }
  return out;
}

export const sumRole = (folders, role, field) =>
  folders.filter((f) => f.role === role).reduce((n, f) => n + f[field], 0);
