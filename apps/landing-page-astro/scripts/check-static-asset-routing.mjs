import assert from 'node:assert/strict';
import { copyFile, mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { unstable_dev } from 'wrangler';

const landing = resolve(import.meta.dirname, '..');
const dist = resolve(landing, process.argv[2] ?? 'dist');
const { assets, compatibility_date } = JSON.parse(
  await readFile(join(landing, 'wrangler.worker.jsonc'), 'utf8')
);
const [bundle] = (await readdir(join(dist, '_astro'))).filter((name) => /\.(m?js|css)$/.test(name));
assert.ok(bundle, 'Landing must publish an Astro bundle');

const paths = [
  '/robots.txt',
  `/_astro/${bundle}`,
  '/images/workbench-720.webp',
  '/fonts/fleet-footer-precise-v1/geist.woff2',
  '/examples/explicit-false-qualification.json',
  '/.well-known/ai-catalog.json',
];
const fixture = await mkdtemp(join(tmpdir(), 'codevetter-assets-'));
try {
  for (const path of [...paths, '/index.html', '/about.html', '/index.md', '/_headers']) {
    const target = join(fixture, 'assets', path);
    await mkdir(dirname(target), { recursive: true });
    await copyFile(join(dist, path), target);
  }
  const config = join(fixture, 'wrangler.json');
  const marker = join(fixture, 'marker.mjs');
  await writeFile(
    config,
    JSON.stringify({
      name: 'landing-routing-test',
      compatibility_date,
      assets: { ...assets, directory: './assets' },
    })
  );
  await writeFile(
    marker,
    'export default { fetch() { return new Response(null, {status: 418}); } };'
  );
  const worker = await unstable_dev(marker, {
    config,
    local: true,
    port: 0,
    inspectorPort: 0,
    persist: false,
    envFiles: [],
    logLevel: 'error',
    experimental: {
      disableExperimentalWarning: true,
      forceLocal: true,
      watch: false,
      liveReload: false,
      showInteractiveDevSession: false,
      fileBasedRegistry: false,
    },
  });
  try {
    for (const path of paths) {
      const response = await worker.fetch(path + '?v=1');
      assert.equal(response.status, 200, path);
      assert.equal(response.headers.get('x-content-type-options'), 'nosniff', path);
      assert.match(response.headers.get('link'), /llms-full\.txt.*rel="describedby"/, path);
      assert.match(response.headers.get('vary'), /Accept/i, path);
      assert.deepEqual(
        Buffer.from(await response.arrayBuffer()),
        await readFile(join(dist, path)),
        path
      );
    }
    assert.match(
      (await worker.fetch('/_astro/' + bundle, { method: 'HEAD' })).headers.get('cache-control'),
      /immutable/
    );
    const catalog = await worker.fetch('/.well-known/ai-catalog.json', { method: 'HEAD' });
    assert.match(catalog.headers.get('content-type'), /application\/ai-catalog\+json/);
    assert.equal(catalog.headers.get('access-control-allow-origin'), '*');
    for (const path of [
      '/',
      '/?mode=agent',
      '/about',
      '/index.md',
      '/api/ai',
      '/openapi.yaml',
      '/unpack/example/old_name',
      '/images/missing.webp',
    ]) {
      const response = await worker.fetch(path, { headers: { accept: 'text/markdown' } });
      assert.equal(response.status, 418, path);
    }
  } finally {
    await worker.stop();
  }
} finally {
  await rm(fixture, { recursive: true, force: true });
}
console.log(
  'Verified asset-first resources, cache and discovery headers, negotiated routes, and missing-asset fallback.'
);
