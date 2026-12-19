import fs from 'node:fs';
const LOG = process.env.PROBE_HOOK_LOG || 'hook-env.txt';
fs.appendFileSync(LOG, JSON.stringify({cwd:process.cwd(), temp:process.env.TEMP, tmp:process.env.TMP, tmpdir:process.env.TMPDIR, ts:Date.now()})+ '\n');
