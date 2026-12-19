import fs from 'node:fs';
import path from 'node:path';
const LOG = process.env.PROBE_HOOK_LOG || 'hook-env.txt';
const expect = process.env.PROBE_EXPECT_TMP;
const same = (value) => Boolean(value && expect && path.resolve(value) === path.resolve(expect));
// Categorical observations only: never log cwd, paths, environment values or timestamps.
const tempOk = same(process.env.TEMP);
const tmpOk = same(process.env.TMP);
const tmpdirOk = same(process.env.TMPDIR);
const agents = path.basename(process.cwd()) === '.agents' ? 1 : 0;
fs.appendFileSync(LOG, `HOOK temp_ok=${tempOk ? 1 : 0} tmp_ok=${tmpOk ? 1 : 0} tmpdir_ok=${tmpdirOk ? 1 : 0} cwd_agents=${agents}\n`);
