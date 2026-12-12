// Fails the build when the receiver bundle exceeds its gzip budget (AGENTS.md §6: 300 KB).
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { gzipSync } from 'node:zlib';

const BUDGET_BYTES = 300 * 1024;
const dir = new URL('../dist/receiver/', import.meta.url).pathname;

function walk(d) {
  return readdirSync(d).flatMap((n) => {
    const p = join(d, n);
    return statSync(p).isDirectory() ? walk(p) : [p];
  });
}

let total = 0;
for (const file of walk(dir)) {
  if (!/\.(js|css|html)$/.test(file)) continue;
  total += gzipSync(readFileSync(file)).length;
}
const kb = (total / 1024).toFixed(1);
console.log(`receiver bundle: ${kb} KB gzipped (budget ${BUDGET_BYTES / 1024} KB)`);
if (total > BUDGET_BYTES) {
  console.error('receiver bundle is over budget');
  process.exit(1);
}
