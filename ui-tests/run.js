import assert from 'assert';
import fs from 'fs';
import path from 'path';
import { fileURLToPath, pathToFileURL } from 'url';

const dir = path.dirname(fileURLToPath(import.meta.url));
let failed = 0;
let passed = 0;
global.test = (name, fn) => {
  try { fn(); passed++; } catch (e) { failed++; console.error(`FAILED ${name}\n${e.stack}\n`); }
};
global.assert = assert.strict;
(async () => {
  for (const f of fs.readdirSync(dir).filter((f) => f.endsWith('.test.js'))) await import(pathToFileURL(path.join(dir, f)).href);
  console.log(`ui tests: ${passed} passed, ${failed} failed`);
  process.exit(failed ? 1 : 0);
})();
