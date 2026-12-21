import {copyFile, mkdir, rm, writeFile} from 'node:fs/promises';
import {basename, dirname} from 'node:path';
import {fileURLToPath} from 'node:url';
import {build} from 'esbuild';

const desktop = new URL('../', import.meta.url);
const workers = {
  'composerGlow.worker': 'features/composer/renderer/composerGlow.worker.ts',
};
const common = {
  absWorkingDir: fileURLToPath(desktop),
  bundle: true,
  target: 'es2022',
  define: {'process.env.NODE_ENV': '"production"'},
};
const resizeObserver = {
  name: 'astryx-document-resize-observers',
  setup(build) {
    let matched = false;
    build.onLoad({filter: /[\\/]@astryxdesign[\\/]core[\\/]dist[\\/]utils[\\/]sharedResizeObserver\.js$/}, () => {
      matched = true;
      return {contents: "export * from './ui/sharedResizeObserver.ts';", resolveDir: common.absWorkingDir};
    });
    build.onEnd(() => {
      if (!matched) throw new Error('Astryx sharedResizeObserver.js was not found in the renderer bundle');
    });
  },
};
const mathModule = {
  name: 'temml-module',
  setup(build) {
    build.onResolve({filter: /^temml$/}, () => ({path: './temml.js', external: true}));
  },
};
const browser = {
  ...common,
  platform: 'browser',
  format: 'iife',
  jsx: 'automatic',
  assetNames: 'assets/[name]-[hash]',
  loader: {'.woff2': 'file', '.woff': 'file', '.ttf': 'file'},
  minify: true,
};

const web = new URL('dist/web/', desktop);
const [webBuild] = await Promise.all([
  build({
    ...browser,
    plugins: [mathModule],
    define: {...common.define, 'process.platform': '"win32"'},
    entryPoints: {index: 'app/web/main.tsx'},
    outdir: 'dist/web',
    write: false,
  }),
  build({
    ...common,
    entryPoints: {main: 'app/host/main.ts', preload: 'app/host/preload.ts'},
    outdir: 'dist',
    outExtension: {'.js': '.cjs'},
    platform: 'node',
    format: 'cjs',
    external: ['electron', '*.node'],
  }),
  build({...browser, banner: {js: '"use strict";'}, entryPoints: ['features/user-tiles/worker/tile-host.worker.ts'],
    outfile: 'dist/renderer/tile-host.worker.js'}),
  build({...browser, format: 'esm', entryPoints: [fileURLToPath(import.meta.resolve('temml'))],
    outfile: 'dist/renderer/temml.js'}),
  build({...browser, plugins: [resizeObserver, mathModule], entryPoints: {index: 'app/renderer/bootstrap.tsx', ...workers}, outdir: 'dist/renderer'}),
]);
await rm(web, {recursive: true, force: true});
await mkdir(web);
for (const {path, contents} of webBuild.outputFiles) {
  const output = basename(dirname(path)) === 'assets' ? new URL(`dist/renderer/assets/${basename(path)}`, desktop) : path;
  await writeFile(output, contents);
}

const licenses = [
  [import.meta.resolve('@fontsource/jetbrains-mono/LICENSE'), 'JetBrains-Mono-LICENSE.txt'],
  [import.meta.resolve('@fontsource/noto-color-emoji/LICENSE'), 'Noto-Color-Emoji-LICENSE.txt'],
  ['features/session-controls/renderer/LICENSE-LobeHub', 'LobeHub-LICENSE.txt'],
  ['node_modules/temml/LICENSE', 'Temml-LICENSE.txt'],
];
for (const [from, to] of licenses) await copyFile(new URL(from, desktop), new URL(`dist/renderer/assets/${to}`, desktop));
await copyFile(new URL('app/renderer/index.html', desktop), new URL('dist/renderer/index.html', desktop));
await copyFile(new URL('app/web/index.html', desktop), new URL('dist/web/index.html', desktop));
await copyFile(new URL('app/web/manifest.webmanifest', desktop), new URL('dist/web/manifest.webmanifest', desktop));
for (const size of [192, 512]) {
  await copyFile(new URL(`assets/web-${size}.png`, desktop), new URL(`dist/web/icon-${size}.png`, desktop));
}
await mkdir(new URL('dist/assets', desktop), {recursive: true});
await copyFile(new URL('assets/omp.ico', desktop), new URL('dist/assets/omp.ico', desktop));
await copyFile(new URL('assets/tray.png', desktop), new URL('dist/assets/tray.png', desktop));
