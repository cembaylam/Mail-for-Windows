// What the main window knows right now.
export const S = {
  general: { previewLines: 2, conversations: true },
  accounts: [],
  statuses: {},
  folders: [],
  flagged: 0,
  outbox: [],
  settingsPath: '',
  problem: null,
  /** What is open: {folder} | {role} | {flagged} | {outbox} */
  place: { role: 'inbox' },
};

export const account = (id) => S.accounts.find((a) => a.id === id);
export const folder = (id) => S.folders.find((f) => f.id === id);
export const samePlace = (a, b) => JSON.stringify(a) === JSON.stringify(b);

/** The role of the open mailbox, if it has one. */
export const placeRole = () => S.place.role || (S.place.folder && folder(S.place.folder)?.role) || null;

export function placeTitle(p = S.place) {
  if (p.outbox) return 'Outbox';
  if (p.flagged) return 'Flagged';
  if (p.role === 'inbox') return S.accounts.length > 1 ? 'All Inboxes' : 'Inbox';
  if (p.role) return { drafts: 'Drafts', sent: 'Sent' }[p.role];
  const f = folder(p.folder);
  if (!f) return '';
  const name = { inbox: 'Inbox', drafts: 'Drafts', sent: 'Sent', archive: f.holdsAll ? 'All Mail' : 'Archive', junk: 'Junk', trash: 'Trash' }[f.role] || f.name;
  return S.accounts.length > 1 ? `${name} — ${account(f.accountId)?.label}` : name;
}
