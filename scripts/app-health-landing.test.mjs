import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import vm from 'node:vm';

const layout = await readFile(
  new URL('../apps/landing-page-astro/src/layouts/Layout.astro', import.meta.url),
  'utf8'
);
const logger = await readFile(
  new URL('../apps/landing-page-astro/public/app-health-log.js', import.meta.url),
  'utf8'
);
const publicKey = 'ahk_pub_43b8473a6373800b1c7fac50ccac5c3d5ab760ea53b4f80e65dd981871bfae3f';

test('the landing page uses one origin-bound App Health project', () => {
  assert.equal((layout.match(/health\.sassmaker\.com\/tracker\.js/g) ?? []).length, 1);
  assert.match(layout, new RegExp(`data-key="${publicKey}"`));
  assert.match(layout, /data-project="app-963a6a0e-a082-4f60-a87a-b1b457bfc49a"/);
  assert.match(layout, /data-endpoint="https:\/\/ingest\.sassmaker\.com\/v1\/browser"/);
  assert.match(logger, new RegExp(publicKey));
});

const pilot = 'verification_pilot_opened';
const destination = 'https://sassmaker.com/#commission-title';

function activation({
  name = pilot,
  href = destination,
  attrs = '',
  event = {},
  tracker = {},
  base = false,
} = {}) {
  const calls = [];
  let capture;
  let bubble;
  let timeout;
  const link = {
    href,
    isConnected: true,
    tagName: 'A',
    textContent: 'Optional service',
    closest: () => link,
    getAttribute: () => name,
    matches: (selector) => selector === 'a[href]' || (attrs !== '' && selector.includes(attrs)),
  };
  const context = {
    window: {
      appHealth: {
        track: (label) => calls.push(label),
        flushForNavigation: () => {
          calls.push('handoff');
          return true;
        },
        flush: () => calls.push('flush'),
        ...tracker,
      },
      addEventListener: (type, listener) => {
        if (type === 'click') bubble = listener;
      },
    },
    document: {
      addEventListener: (type, listener) => {
        if (type === 'click') capture = listener;
      },
      querySelector: () => base,
    },
    crypto: { randomUUID: () => 'test-id' },
    navigator: {},
    location: {
      href: 'https://codevetter.com/benchmark#review-challenge',
      pathname: '/benchmark',
      assign: (url) => calls.push(url),
    },
    fetch: async () => calls.push('log'),
    setTimeout: (resolve, ms) => {
      timeout = { resolve, ms };
    },
    clearTimeout() {},
  };
  vm.runInNewContext(logger, context);
  const click = {
    target: link,
    cancelable: true,
    button: 0,
    preventDefault: () => calls.push('prevent'),
    ...event,
  };
  capture(click);
  const done = bubble(click);
  return { calls, done, timeout };
}

test('one log and one tracked activation precede one navigation handoff', async () => {
  for (const name of [
    pilot,
    'verification_recipe_opened',
    'verification_proof_opened',
    'benchmark_opened',
    'repo_unpack_opened',
    'repo_unpack_scan_guide_opened',
    'verification_install_opened',
  ]) {
    const { calls, done } = activation({ name });
    assert.deepEqual(calls, ['log', name, 'prevent', 'handoff']);
    await done;
    assert.deepEqual(calls, ['log', name, 'prevent', 'handoff', destination]);
  }
});

test('the header Download link hands off one existing action before same-tab navigation', async () => {
  const name = 'download.intent';
  const href = new URL('/download', 'https://codevetter.com/unpack/cli').href;
  for (const detail of [0, 1]) {
    const { calls, done } = activation({ name, href, event: { detail } });
    assert.deepEqual(calls, ['log', name, 'prevent', 'handoff']);
    await done;
    assert.deepEqual(calls, ['log', name, 'prevent', 'handoff', href]);
  }
});

test('native link behavior survives modifiers, opted-out links and a missing tracker API', async () => {
  for (const options of [
    ...['altKey', 'ctrlKey', 'metaKey', 'shiftKey', 'defaultPrevented'].map((key) => ({
      event: { [key]: true },
    })),
    { event: { button: 1 } },
    { event: { cancelable: false } },
    ...[
      '[download]',
      '[target]',
      '[ping]',
      '[referrerpolicy]',
      '[rel~=noreferrer]',
      '[attributionsrc]',
    ].map((attrs) => ({ attrs })),
    { base: true },
    { href: 'https://codevetter.com/benchmark#other' },
    { href: 'mailto:help@example.org' },
    { tracker: { flushForNavigation: undefined } },
    { name: 'download.intent', event: { metaKey: true } },
    { name: 'download.intent', tracker: { flushForNavigation: undefined } },
    { name: 'download.release' },
  ]) {
    const { calls, done } = activation(options);
    await done;
    assert.deepEqual(calls, ['log', options.name ?? pilot]);
  }
});

test('refused beacon falls back once and shares the original 180 ms deadline', async () => {
  for (const refused of [true, false]) {
    const pending = new Promise(() => {});
    let fallback = 0;
    const { calls, done, timeout } = activation({
      tracker: {
        flushForNavigation: () => (refused ? false : pending),
        flush: () => {
          fallback++;
          return pending;
        },
      },
    });
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(timeout.ms, 180);
    assert.equal(fallback, refused ? 1 : 0);
    assert.deepEqual(calls, ['log', pilot, 'prevent']);
    timeout.resolve();
    await done;
    assert.deepEqual(calls, ['log', pilot, 'prevent', destination]);
  }
});

test('transport errors cannot strand the user or repeat navigation', async () => {
  for (const tracker of [
    {
      flushForNavigation: () => {
        throw new Error('unavailable');
      },
    },
    {
      flushForNavigation: async () => {
        throw new Error('refused');
      },
    },
    {
      flushForNavigation: () => false,
      flush: async () => {
        throw new Error('expired');
      },
    },
  ]) {
    const { calls, done } = activation({ tracker });
    await done;
    assert.deepEqual(calls, ['log', pilot, 'prevent', destination]);
  }
});
