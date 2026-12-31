import {execFileSync, spawnSync} from 'node:child_process';
import {constants, copyFileSync, cpSync, existsSync, lstatSync, mkdirSync, readdirSync, readFileSync, realpathSync, symlinkSync, utimesSync, writeFileSync} from 'node:fs';
import {basename, dirname, extname, isAbsolute, join, relative, resolve, sep} from 'node:path';
import {fileURLToPath} from 'node:url';
import {discover, select} from '../verification/catalog.ts';
import type {Catalog} from '../verification/catalog.ts';
import {cargoWorkspace} from '../verification/discovery-cargo.ts';
import type {Workspace} from '../verification/discovery-cargo.ts';
import {optimize} from '../verification/optimize.ts';
import {requirements, selectRust} from '../verification/plan.ts';
import {python} from '../verification/platforms.ts';
import {timings} from '../verification/result-state.ts';
import {hash, language} from './discover.ts';
import type {Mutant} from './discover.ts';
import type {Attempt, Budget, FileReport, Outcome, Progress, Result} from './index.ts';

const runner = fileURLToPath(new URL('../verification/result-tests.ts', import.meta.url));
const daemon = fileURLToPath(new URL('../../.github/ci/ci_go.py', import.meta.url));
interface Suite {
  checks: string[];
  costMs: number;
  unmeasuredMutant?: boolean;
  docKey?: string;
  alone?: Suite;
  compiledFile?(): boolean;
  run(baseline: boolean): Outcome;
}

export function parseDepInfo(text: string, normalize: (path: string) => string | undefined, out: Set<string>) {
  const joined = text.replace(/\\\r?\n/g, ' ');
  for (const line of joined.split(/\r?\n/)) {
    const index = line.search(/:(?:\s|$)/);
    if (index === -1) continue;
    const deps = line.slice(index + 1).trim();
    if (!deps) continue;
    for (const raw of deps.split(/(?<!\\)\s+/)) {
      if (!raw) continue;
      const file = normalize(raw.replace(/\\([ #$])|\$\$/g, (_, ch) => ch ?? '$'));
      if (file && file.endsWith('.rs')) out.add(file);
    }
  }
}

const shared = 'shared';

export interface PrecompiledBuild {
  featureSets: Record<string, string[]>;
  packages: string[];
}

export interface RustTarget {
  packages: string[] | 'all';
  netd?: boolean;
  stub?: boolean;
}

export interface CargoDocInfo {
  doctest: Set<string>;
  library: Set<string>;
}

const libraryKinds = new Set(['lib', 'rlib', 'cdylib', 'dylib', 'staticlib', 'proc-macro']);
const docComment = /(?:^|[{}()\[\],;])[^\S\n]*(?:\/\/[/!]|\/\*[*!])|#!?\[[^\]]*\bdoc\s*=/m;

function documented(manifest: string) {
  const dir = dirname(manifest);
  return readdirSync(dir, {recursive: true, encoding: 'utf8'})
    .some(path => path.endsWith('.rs') && docComment.test(readFileSync(join(dir, path), 'utf8')));
}

export function cargoDocInfo(root: string): CargoDocInfo {
  const raw = execFileSync('cargo', ['metadata', '--format-version=1', '--no-deps', '--offline', '--locked', '--manifest-path', join(root, 'Cargo.toml')], {
    cwd: root, encoding: 'utf8', maxBuffer: 32 * 1024 * 1024,
  });
  const meta: {workspace_members: string[]; packages: {id: string; name: string; manifest_path: string; targets: {kind: string[]; doctest?: boolean}[]}[]} = JSON.parse(raw);
  const members = new Set(meta.workspace_members);
  const doctest = new Set<string>();
  const library = new Set<string>();
  for (const pkg of meta.packages) {
    if (!members.has(pkg.id)) continue;
    if (pkg.targets.some(t => t.doctest) && documented(pkg.manifest_path)) doctest.add(pkg.name);
    if (pkg.targets.some(t => t.kind.some(k => libraryKinds.has(k)))) library.add(pkg.name);
  }
  return {doctest, library};
}

export function rustDocPackages(checks: string[], info: CargoDocInfo, hasFeaturesCrate: boolean) {
  if (!checks.some(name => info.doctest.has(name))) return [];
  const selected = checks.filter(name => info.library.has(name));
  const args = selected.flatMap(name => ['-p', name]);
  if (hasFeaturesCrate && !selected.includes('omgui-ci-features')) args.push('-p', 'omgui-ci-features');
  return args;
}

export function rustPackages(cargo: Workspace, names: Set<string>) {
  if (names.size && cargo.packages.has('omgui-ci-features')) names.add('omgui-ci-features');
  return [...names].flatMap(name => ['-p', name]);
}

export function rustScope(cargo: Workspace, name: string, featureSets: Record<string, string[]>, nextest: boolean) {
  const names = new Set([name]);
  const direct = new Set(cargo.packages.get(name)!.dependencies.map(dep => cargo.directories.get(dep.directory)));
  const enabled: string[] = [];
  const indirect: string[] = [];
  let dependencies: Set<string> | undefined;
  for (const [pkg, active] of Object.entries(featureSets)) {
    if (pkg === name || direct.has(pkg)) {
      for (const feature of active) enabled.push(`${pkg}/${feature}`);
    } else if (nextest && (dependencies ??= cargo.closure([name], false)).has(pkg)) {
      names.add(pkg);
      for (const feature of active) indirect.push(`${pkg}/${feature}`);
    }
  }
  const packages = rustPackages(cargo, names);
  const docFeatures = enabled.length ? ['--features', enabled.join(',')] : [];
  if (!indirect.length) return {packages: packages.concat(docFeatures), docFeatures, filter: []};
  packages.push('--no-default-features', '--features', enabled.concat(indirect).join(','));
  return {packages, docFeatures, filter: ['-E', `package(=${name})`]};
}

export function rustSuites(cargo: Workspace, file: string) {
  const selected = selectRust(cargo, [file], false, []);
  if (!selected) throw new Error(`Planner did not select a package for ${file}`);
  const owner = cargo.owner(file);
  const remaining = new Set(selected.packages === 'all' ? cargo.packages.keys() : selected.packages);
  const ordered: string[] = [];
  if (owner && remaining.delete(owner)) ordered.push(owner);
  for (const name of ordered) {
    for (const consumer of cargo.reverse.get(name) ?? []) {
      if (remaining.delete(consumer)) ordered.push(consumer);
    }
  }
  ordered.push(...[...remaining].sort());
  const features = cargo.packages.has('omgui-ci-features');
  const unifiers = features ? [] : ordered.filter(name => cargo.packages.get(name)!.targets.some(target => target.kind.includes('cdylib')));
  return ordered.map(name => {
    const docs = name === owner ? [name, ...unifiers.filter(other => other !== name)] : [name];
    return {job: requirements(cargo, [name]), checks: [name], docs};
  });
}

export function canReuse(archived: RustTarget | undefined, job: RustTarget) {
  if (!archived) return false;
  if (job.stub && !archived.stub) return false;
  if (job.netd && !archived.netd) return false;
  if (archived.packages === 'all') return true;
  if (job.packages === 'all') return false;
  return job.packages.every(name => archived.packages.includes(name));
}

export function orderMutants(mutants: Mutant[]) {
  const groups = new Map<string, {mutant: Mutant; rank: string}[]>();
  for (const mutant of mutants) {
    let group = groups.get(mutant.file);
    if (!group) {
      group = [];
      groups.set(mutant.file, group);
    }
    group.push({mutant, rank: hash(mutant.key)});
  }
  const files = [...groups.entries()]
    .map(([file, items]) => ({
      file,
      rank: hash(file),
      items: items.sort((a, b) => (a.rank < b.rank ? -1 : a.rank > b.rank ? 1 : a.mutant.key < b.mutant.key ? -1 : a.mutant.key > b.mutant.key ? 1 : 0)),
    }))
    .sort((a, b) => (a.rank < b.rank ? -1 : a.rank > b.rank ? 1 : a.file < b.file ? -1 : a.file > b.file ? 1 : 0));
  const ordered: Mutant[] = [];
  for (let round = 0; ; round++) {
    let added = false;
    for (const {items} of files) {
      if (round < items.length) {
        ordered.push(items[round].mutant);
        added = true;
      }
    }
    if (!added) break;
  }
  return ordered;
}

export function fitsBaseline(report: FileReport, reports: Map<string, FileReport>, results: Result[], remainingMs: number) {
  let blocked = false;
  let worst = 0;
  for (const result of results) {
    if (result.status !== 'killed' && result.status !== 'survived' && result.status !== 'truncated') continue;
    if (result.durationMs < remainingMs) continue;
    const previous = reports.get(result.file)!;
    if (!previous.checks.length) continue;
    const prevLang = language(previous.file);
    const nextLang = language(report.file);
    if (prevLang && nextLang && prevLang !== nextLang) continue;
    if (previous.checks.every(check => report.checks.includes(check))) {
      blocked = true;
      worst = Math.max(worst, result.durationMs);
    }
  }
  if (blocked) {
    report.costMs = Math.max(report.costMs, worst);
    return false;
  }
  return true;
}

export function replaceSource(path: string, source: Buffer | string) {
  const previous = lstatSync(path);
  if (typeof source === 'string') copyFileSync(source, path);
  else writeFileSync(path, source);
  utimesSync(path, previous.atime, new Date(Math.max(previous.mtimeMs, Date.now()) + 1000));
}

function sandbox(root: string, work: string, paths: string[]) {
  const dirs = new Set<string>();
  for (const path of paths) {
    const input = join(root, path);
    const stat = lstatSync(input, {throwIfNoEntry: false});
    if (!stat?.isFile()) continue;
    const output = join(work, path);
    const dir = dirname(output);
    if (!dirs.has(dir)) {
      mkdirSync(dir, {recursive: true});
      dirs.add(dir);
    }
    copyFileSync(input, output, constants.COPYFILE_FICLONE);
    if (process.env.CARGO_TARGET_DIR || process.env.OMGUI_MUTATION_TARGET) utimesSync(output, stat.atime, stat.mtime);
  }
  const modules = join(root, 'desktop/node_modules');
  if (existsSync(modules)) symlinkSync(realpathSync(modules), join(work, 'desktop/node_modules'), 'junction');
}

function send(state: Progress) {
  return new Promise<void>((resolve, reject) => {
    process.send!(state, undefined, undefined, error => {
      if (error) reject(error);
      else resolve();
    });
  });
}

export async function exercise(root: string, work: string, paths: string[], files: Map<string, Buffer>, mutants: Mutant[],
    state: Progress, budget: Budget, deadline: number) {
  const suites = new Map<string, Suite[]>();
  const previous = timings(root);
  const precompiled = process.env.OMGUI_MUTATION_TARGET;
  const target = precompiled ? resolve(root, precompiled) : join(work, 'target');
  const buildFile = join(target, 'mutation-build.json');
  const build: PrecompiledBuild = precompiled && existsSync(buildFile) ? JSON.parse(readFileSync(buildFile, 'utf8')) : {featureSets: {}, packages: []};
  const sharedPackages = build.packages.filter(arg => arg !== '-p');
  const env: NodeJS.ProcessEnv = {...process.env, NODE_TEST_CONTEXT: undefined, CARGO_TARGET_DIR: target, CARGO_BUILD_BUILD_DIR: target, CARGO_TERM_COLOR: 'never'};
  const options = {cwd: work, env, encoding: 'utf8', maxBuffer: 32 * 1024 * 1024} as const;
  let rust: ReturnType<typeof rustRunner> | undefined;
  let catalog: Catalog | undefined;
  let nextest: boolean | undefined;
  let docInfo: CargoDocInfo | undefined;
  const doctestUsed = new Map<string, boolean>();
  const compiledBySuite = new Map<string, Set<string>>();
  const docCompiledChecked = new Set<string>();
  const roots = [...new Set([work, root, realpathSync(root)])];
  const cargoBuildError = /^error(?:\[E\d+\]|: (?:could not compile|linking with |failed to run custom build command))/m;
  function normalizeRepoPath(filePath: string) {
    if (!isAbsolute(filePath)) {
      const rel = filePath.replaceAll('\\', '/').replace(/^\.\//, '');
      return rel && !rel.startsWith('../') ? rel : undefined;
    }
    for (const base of roots) {
      const rel = relative(base, filePath).split(sep).join('/');
      if (rel && !rel.startsWith('../') && !isAbsolute(rel)) return rel;
    }
  }
  function collectCompiledArtifacts(args: string[], compiled: Set<string>) {
    const {error, status, stdout, stderr} = spawnSync('cargo', args, options);
    if (error) throw error;
    if (status !== 0) {
      throw new Error(`Unmodified tests failed: cargo ${args.join(' ')}\n${stderr.slice(-2000)}${stdout.slice(-2000)}`);
    }
    let artifacts = 0;
    let depFilesRead = 0;
    for (const row of stdout.split('\n')) {
      if (!row.startsWith('{')) continue;
      const msg = JSON.parse(row) as {reason?: string; target?: {src_path?: string}; filenames?: string[]};
      if (msg.reason !== 'compiler-artifact' || !msg.target?.src_path) continue;
      const srcPath = normalizeRepoPath(msg.target.src_path);
      if (!srcPath) continue;
      artifacts++;
      compiled.add(srcPath);
      for (const artifactPath of msg.filenames ?? []) {
        const dir = dirname(artifactPath);
        const stem = basename(artifactPath, extname(artifactPath));
        const candidates = [join(dir, `${stem}.d`), ...(stem.startsWith('lib') ? [join(dir, `${stem.slice(3)}.d`)] : [])];
        const depPath = candidates.find(candidate => existsSync(candidate));
        if (depPath) {
          parseDepInfo(readFileSync(depPath, 'utf8'), normalizeRepoPath, compiled);
          depFilesRead++;
          break;
        }
      }
    }
    if (artifacts > 0 && depFilesRead === 0) {
      throw new Error('Could not read Cargo dep-info files to determine compiled Rust targets');
    }
  }
  function compiledRustFiles(packages: string[], docPackages: string[], profile: string[], reuse: boolean, file: string) {
    const key = JSON.stringify([packages, docPackages]);
    let compiled = compiledBySuite.get(key);
    if (!compiled) {
      compiled = new Set<string>();
      const args = reuse
        ? ['check', '--locked', ...profile, '--tests', '--message-format=json', ...packages]
        : ['test', '--locked', ...profile, '--no-run', '--message-format=json', ...packages];
      collectCompiledArtifacts(args, compiled);
      compiledBySuite.set(key, compiled);
    }
    if (!compiled.has(file) && docPackages.length && !docCompiledChecked.has(key)) {
      docCompiledChecked.add(key);
      collectCompiledArtifacts(['check', '--locked', ...profile, '--lib', '--message-format=json', ...docPackages], compiled);
    }
    return compiled;
  }
  function hasNextest() {
    return (nextest ??= spawnSync('cargo', ['nextest', '--version'], options).status === 0);
  }
  function invoke(baseline: boolean, cmd: string, args: string[], cwd = work): Outcome {
    const {error, status, stdout, stderr} = spawnSync(cmd, args, {...options, cwd});
    if (error) throw error;
    if (status !== 0 && baseline) throw new Error(`Unmodified tests failed: ${cmd} ${args.join(' ')}\n${stderr.slice(-2000)}${stdout.slice(-2000)}`);
    if (cmd === process.execPath) {
      const rows = stdout.trim().split('\n').map(row => JSON.parse(row));
      if (rows.length !== args.length - 4) throw new Error('Incomplete desktop test results');
      if (status === 1 && rows.some(row => row.status === 'failed')) {
        if (rows.some(row => row.message === 'Test cases or suites were skipped or marked todo')) return 'skipped';
        return rows.some(row => row.status === 'failed' && row.message !== 'No test cases ran' &&
          !/\b(?:SyntaxError|TransformError)\b/.test(row.output)) ? 'killed' : 'unviable';
      }
      if (status === 0) return rows.some(row => row.tests?.passed > 0) ? 'survived' : 'skipped';
    } else if (cmd === python && status === 0) {
      const result = stdout.trim();
      if (result === 'killed' || result === 'survived' || result === 'unviable' || result === 'unexercised' || result === 'skipped') return result;
    } else if (cmd === 'cargo') {
      if (baseline && precompiled && !args.includes('--doc')) {
        const hits = stderr.match(/^\s*Fresh /gm)?.length ?? 0;
        console.error(`Mutation baseline: ${hits} Cargo cache hits in ${target}`);
      }
      if (status && cargoBuildError.test(stderr)) return 'unviable';
      if (args[0] === 'nextest') {
        const tests = stdout.split('\n').filter(row => row.startsWith('{')).map(row => JSON.parse(row)).filter(row => row.type === 'test');
        if (status && tests.some(row => row.event === 'failed')) return 'killed';
        if (status === 0) return tests.some(row => row.event === 'ok') ? 'survived' : 'unexercised';
      } else {
        if (status && (/^test result: FAILED\..* [1-9]\d* failed;/m.test(stdout) ||
            /^error: (?:test|doctest) failed\b/m.test(stderr))) return 'killed';
        if (status === 0) return /^test result: ok\. [1-9]\d* passed;/m.test(stdout) ? 'survived' : 'unexercised';
      }
    }
    throw new Error(`${cmd} ${args.join(' ')} failed: ${(stdout + stderr).slice(-4000)}`);
  }
  function rustRunner() {
    const cargo = cargoWorkspace(root, paths);
    const profile = /^\[profile.ci\]/m.test(readFileSync(join(root, 'Cargo.toml'), 'utf8')) ? ['--profile', 'ci'] : [];
    const exe = process.platform === 'win32' ? '.exe' : '';
    const stub = 'omgui-sandbox-stub';
    const targetStub = join(target, profile.length ? 'ci' : 'debug', `${stub}${exe}`);
    const targetNetd = join(target, 'backend-runtime', `omgui-netd${exe}`);
    const originalStub = join(work, `original-stub${exe}`);
    const mutantStub = join(work, `mutant-stub${exe}`);
    const archive = process.env.OMGUI_MUTATION_RUNTIME;
    const manifest = archive && join(archive, 'plan.json');
    const archivedPlan = manifest && existsSync(manifest) ? JSON.parse(readFileSync(manifest, 'utf8')) as RustTarget : undefined;
    const archivedNetd = Boolean(archivedPlan?.netd) && existsSync(join(archive!, `omgui-netd${exe}`));
    const archivedStub = Boolean(archivedPlan?.stub) && existsSync(join(archive!, `${stub}${exe}`));
    function prepare(job: RustTarget, affectsStub: boolean, baseline: boolean) {
      delete env.OMGUI_NETD;
      delete env.OMGUI_SANDBOX_STUB;
      delete env.NEXTEST_EXPERIMENTAL_LIBTEST_JSON;
      if (job.netd) {
        env.OMGUI_NETD = archivedNetd ? join(archive!, `omgui-netd${exe}`)
          : precompiled && existsSync(targetNetd) ? targetNetd
          : join(work, `omgui-netd${exe}`);
        if (!existsSync(env.OMGUI_NETD)) execFileSync('go', ['build', '-C', 'netd', '-buildvcs=false', '-tags', 'omgui_netd_test', '-o', env.OMGUI_NETD, './cmd/omgui-netd'], options);
      }
      if (job.stub) {
        const rebuild = !baseline && affectsStub;
        if (rebuild && !archivedStub && !existsSync(originalStub) && precompiled && existsSync(targetStub)) {
          copyFileSync(targetStub, originalStub);
        }
        env.OMGUI_SANDBOX_STUB = !rebuild && archivedStub ? join(archive!, `${stub}${exe}`) : rebuild ? mutantStub : originalStub;
        if (rebuild || !existsSync(env.OMGUI_SANDBOX_STUB)) {
          if (!rebuild && precompiled && existsSync(targetStub)) {
            copyFileSync(targetStub, env.OMGUI_SANDBOX_STUB);
          } else {
            const built = spawnSync('cargo', ['build', '--locked', ...profile, '-p', stub], options);
            if (built.error) throw built.error;
            if (built.status !== 0) {
              if (!baseline && cargoBuildError.test(built.stderr)) return 'unviable';
              throw new Error(`Stub build failed: ${built.stderr.slice(-4000)}`);
            }
            copyFileSync(targetStub, env.OMGUI_SANDBOX_STUB);
          }
        }
      }
    }
    function nextestArgs(...args: string[]) {
      env.NEXTEST_EXPERIMENTAL_LIBTEST_JSON = '1';
      return ['nextest', 'run', '--locked', ...profile.length ? ['--cargo-profile', 'ci'] : [], '--no-tests', 'warn', '--message-format', 'libtest-json-plus', ...args];
    }
    return {cargo, profile, prepare, nextestArgs, archived: archivedPlan && {...archivedPlan, netd: archivedNetd, stub: archivedStub}};
  }
  function measureTogether() {
    const {cargo, prepare, nextestArgs} = (rust ??= rustRunner());
    prepare(requirements(cargo, sharedPackages), false, true);
    const {error, stdout, stderr} = spawnSync('cargo', nextestArgs('--no-fail-fast', ...build.packages), options);
    if (error) throw error;
    if (!/^\s*Summary \[[^\]]*\]\s+\d+ tests? run:/m.test(stderr)) {
      console.error(`Shared Rust baseline did not finish: ${stderr.slice(-2000)}`);
      return;
    }
    const passed = new Map<string, boolean>();
    for (const line of stdout.split('\n')) {
      if (!line.startsWith('{')) continue;
      const row: {type: string; event: string; passed: number; nextest?: {crate: string}} = JSON.parse(line);
      if (row.type !== 'suite' || row.event === 'started' || !row.nextest) continue;
      const name = row.nextest.crate;
      if (row.event !== 'ok') passed.set(name, false);
      else if (row.passed && !passed.has(name)) passed.set(name, true);
    }
    for (const [name, ok] of passed) if (ok) record(sharedId(name), 'survived', 0);
  }
  function sharedId(name: string) {
    return JSON.stringify(['rust', shared, name]);
  }
  function suiteId(file: string, suite: Suite) {
    return JSON.stringify([language(file), language(file) === 'go' ? file : suite.docKey, ...suite.checks]);
  }
  function record(id: string, outcome: Outcome, ms: number) {
    const baseline: [string, Outcome, number] = [id, outcome, ms];
    measured.set(id, baseline);
    state.baselines.push(baseline);
    return baseline;
  }
  function measure(file: string, suite: Suite) {
    const begun = Date.now();
    const outcome = suite.checks.length ? suite.run(true) : 'unexercised';
    if (outcome === 'killed' || outcome === 'unviable') throw new Error(`Unmodified tests failed for ${file}: ${outcome}`);
    return record(suiteId(file, suite), outcome, suite.unmeasuredMutant ? 0 : Date.now() - begun);
  }
  function plan(file: string): Suite[] {
    switch (language(file)) {
      case 'lint': {
        const checks = paths.filter(path => path.startsWith('tooling/lint/') && path.endsWith('.test.ts'));
        return [{checks, costMs: 0,
          run: baseline => invoke(baseline, process.execPath, ['--experimental-strip-types', runner, 'tooling', 'quiet', ...checks], join(work, 'desktop'))}];
      }
      case 'desktop': {
        catalog ??= discover(root);
        const selected = select(catalog, {affected: [file], tiers: ['unit'], platform: process.platform});
        const checks = selected.map(check => check.file);
        const cost = optimize(selected, previous);
        return [{checks, costMs: cost.unknownChecks ? 0 : cost.estimatedWorkMs,
          run: baseline => invoke(baseline, process.execPath, ['--experimental-strip-types', runner, 'unit', 'quiet', ...checks], join(work, 'desktop'))}];
      }
      case 'go': return [{checks: ['netd'], costMs: 0, run: baseline => invoke(baseline, python, [daemon, 'mutation', file])}];
      case 'rust': {
        const {cargo, profile, archived, prepare, nextestArgs} = (rust ??= rustRunner());
        const stub = 'omgui-sandbox-stub';
        const owner = cargo.owner(file);
        const affectsStub = owner !== undefined && cargo.packages.has(stub) && cargo.closure([stub], false).has(owner);
        const useNextest = hasNextest();
        const features = cargo.packages.has('omgui-ci-features');
        return rustSuites(cargo, file).map(({job, checks, docs}): Suite => {
          const [name] = checks;
          const {packages, filter, docFeatures} = rustScope(cargo, name, build.featureSets, useNextest);
          const docPackages = rustDocPackages(docs, docInfo ??= cargoDocInfo(root), features);
          if (docPackages.length) docPackages.push(...docFeatures);
          const reuse = canReuse(archived, job);
          function suite(selection: string[], needs: RustTarget, docKey: string, alone?: Suite): Suite {
            return {
              checks, docKey, alone, costMs: 0, unmeasuredMutant: reuse || Boolean(precompiled),
              compiledFile: () => compiledRustFiles(packages, docPackages, profile, reuse, file).has(file),
              run(baseline) {
                if (prepare(needs, affectsStub, baseline) === 'unviable') return 'unviable';
                if (reuse && baseline) return 'survived';
                const unitOutcome = invoke(baseline, 'cargo', useNextest
                  ? nextestArgs(...(baseline && precompiled ? ['--cargo-verbose'] : []), ...selection)
                  : ['test', '--locked', '--tests', ...baseline && precompiled ? ['--verbose'] : [], ...profile, ...packages]);
                if ((unitOutcome === 'survived' || unitOutcome === 'unexercised') && docPackages.length && doctestUsed.get(docKey) !== false) {
                  const docOutcome = invoke(baseline, 'cargo', ['test', '--locked', ...profile, '--doc', ...docPackages]);
                  doctestUsed.set(docKey, docOutcome !== 'unexercised');
                  if (docOutcome !== 'unexercised') return docOutcome;
                }
                return unitOutcome;
              },
            };
          }
          const alone = suite([...packages, ...filter], job, JSON.stringify(docPackages));
          if (name === owner || docPackages.length || !measured.has(sharedId(name))) return alone;
          return suite([...build.packages, '-E', `package(=${name})`], requirements(cargo, sharedPackages), shared, alone);
        });
      }
      default: throw new Error(`No mutation suite for ${file}`);
    }
  }
  const reports = new Map(state.files.map(report => [report.file, report]));
  const measured = new Map(state.baselines.map(entry => [entry[0], entry]));
  const fresh = !reports.size;
  if (fresh) {
    for (const file of files.keys()) reports.set(file, {file, checks: [], total: 0, sampled: 0, viable: 0, costMs: 0, elapsedMs: 0});
    for (const mutant of mutants) reports.get(mutant.file)!.total++;
    state.files = [...reports.values()];
  }
  await send(state);
  if (!mutants.length) return;
  if (fresh) sandbox(root, work, paths);
  const completed = new Set(state.results.map(row => row.key));
  const exhausted = new Set(state.results.filter(row => row.status === 'timeout' || row.status === 'truncated').map(row => row.file));
  const order = orderMutants(mutants).filter(mutant => !completed.has(mutant.key) && !exhausted.has(mutant.file));
  if (fresh && !precompiled && process.env.CARGO_TARGET_DIR && order.some(mutant => language(mutant.file) === 'rust')) {
    const cache = resolve(root, process.env.CARGO_TARGET_DIR, 'ci');
    if (existsSync(cache)) cpSync(cache, join(target, 'ci'), {recursive: true, preserveTimestamps: true, mode: constants.COPYFILE_FICLONE});
  }
  async function whileUnmodified({file, key, line}: Mutant, phase: 'setup' | 'baseline', step: () => void) {
    const since = Date.now();
    state.active = {attempt: {file, key, line}, since, deadline: Math.min(deadline, since + budget.fileMs), phase};
    await send(state);
    step();
    state.active = undefined;
    await send(state);
  }
  if (fresh && build.packages.length) {
    const first = order.find(mutant => language(mutant.file) === 'rust');
    if (first && hasNextest()) await whileUnmodified(first, 'setup', measureTogether);
    for (const mutant of order) {
      const {file} = mutant;
      if (language(file) !== 'rust' || suites.has(file)) continue;
      await whileUnmodified(mutant, 'baseline', () => {
        const stages = plan(file);
        suites.set(file, stages);
        if (stages[0].compiledFile?.() === false) return;
        for (const suite of hasNextest() ? stages : stages.slice(0, 1)) {
          if (measured.has(suiteId(file, suite))) continue;
          try {
            measure(file, suite);
          } catch (error) {
            console.error(`Mutation baseline for ${suite.checks[0]} will be repeated: ${error instanceof Error ? error.message : String(error)}`);
          }
        }
      });
    }
  }
  let viable = state.files.reduce((sum, report) => sum + report.viable, 0);
  for (let index = 0; index < order.length; index++) {
    if (viable >= budget.prCount) break;
    const {file, start, end, replacement, key, line} = order[index];
    const report = reports.get(file)!;
    const since = Date.now();
    if (since >= deadline) break;
    const until = Math.min(deadline, since + budget.fileMs - report.elapsedMs);
    if (report.viable >= budget.fileCount || (report.viable + 1) * report.costMs > budget.fileMs ||
        since + report.costMs >= until) continue;
    let stages = suites.get(file);
    if (!stages) {
      stages = plan(file);
      suites.set(file, stages);
    }
    const attempt: Attempt = {file, key, line};
    const path = join(work, file);
    let status: Outcome | undefined;
    let runMs = 0;
    let original: Buffer | undefined;
    const queue = [...stages];
    for (const suite of queue) {
      if (suite.compiledFile) attempt.check = suite.checks[0];
      state.active = {attempt, since, deadline: until, phase: 'baseline'};
      await send(state);
      if (!status && suite.compiledFile?.() === false) continue;
      for (const check of suite.checks) if (!report.checks.includes(check)) report.checks.push(check);
      let baseline = measured.get(suiteId(file, suite));
      if (!baseline) {
        if (!status && !fitsBaseline(report, reports, state.results, until - since)) break;
        if (original) {
          replaceSource(path, original);
          original = undefined;
        }
        baseline = measure(file, suite);
      }
      let outcome = baseline[1];
      if (outcome === 'survived') {
        const before = Date.now();
        const unmeasured = Boolean(suite.unmeasuredMutant) && !baseline[2];
        const limit = unmeasured ? until : before + Math.max(3 * baseline[2], baseline[2] + 5_000);
        if (!original) {
          original = files.get(file) ?? readFileSync(path);
          files.set(file, original);
          replaceSource(path, Buffer.concat([original.subarray(0, start), Buffer.from(replacement), original.subarray(end)]));
        }
        state.active.phase = limit < until ? 'mutant' : 'tail';
        state.active.deadline = Math.min(limit, until);
        await send(state);
        outcome = suite.run(false);
        const elapsed = Date.now() - before;
        runMs += elapsed;
        if (unmeasured && !precompiled && outcome === 'survived') baseline[2] = Math.max(1, elapsed);
        report.costMs = Math.max(report.costMs, suite.costMs, runMs);
      }
      if (outcome === 'unviable' && suite.alone) {
        queue.splice(queue.indexOf(suite) + 1, 0, suite.alone);
        continue;
      }
      if (outcome === 'unexercised' && status === 'survived') continue;
      status = outcome;
      if (status !== 'survived' && status !== 'unexercised') break;
    }
    if (original) replaceSource(path, original);
    if (!status) {
      if (!report.checks.length) state.results.push({file, key, line, status: 'inactive', durationMs: 0});
      state.active = undefined;
      await send(state);
      continue;
    }
    const durationMs = Date.now() - since;
    if (status !== 'killed') delete attempt.check;
    state.results.push({...attempt, status, durationMs});
    report.elapsedMs += durationMs;
    report.sampled++;
    if (status === 'survived' || status === 'killed') {
      report.viable++;
      viable++;
    } else if (status === 'unviable' && !report.viable) {
      const next = order.findIndex((item, i) => i > index && item.file === file);
      if (next > index + 1) order.splice(index + 1, 0, ...order.splice(next, 1));
    }
    state.active = undefined;
    await send(state);
  }
}
