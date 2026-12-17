// Recognising addresses while they are typed.

export function parseAddresses(input) {
  const parts = [];
  let cur = '';
  let quoted = false;
  let angle = false;
  for (const c of input) {
    if (c === '"') quoted = !quoted;
    else if (c === '<' && !quoted) angle = true;
    else if (c === '>' && !quoted) angle = false;
    else if (/[,;\n]/.test(c) && !quoted && !angle) { parts.push(cur); cur = ''; continue; }
    cur += c;
  }
  parts.push(cur);
  return parts.map((p) => p.trim()).filter(Boolean).map((p) => {
    const m = p.match(/^(.*)<([^<>]*)>\s*$/s);
    return m
      ? { name: m[1].trim().replace(/^"|"$/g, '').trim(), email: m[2].trim() }
      : { name: '', email: p.replace(/^"|"$/g, '') };
  });
}

export const isValid = (email) =>
  /^[^\s<>,;:"()[\]\\@]+@[^\s<>,;:"()[\]\\@.-][^\s<>,;:"()[\]\\@]*$/.test(email) && !email.includes('..') && !/[.-]$/.test(email);
