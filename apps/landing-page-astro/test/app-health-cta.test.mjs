import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { stripTypeScriptTypes } from 'node:module';
import { test } from 'node:test';
import vm from 'node:vm';

const appRoot = new URL('../', import.meta.url);

test('benchmark entry points declare the catalog CTA event', async () => {
  const files = [
    'src/components/Footer.astro',
    'src/pages/xray/index.astro',
    'src/pages/about.astro',
    'src/pages/download.astro',
    'src/pages/benchmark/optimization.astro',
  ];

  for (const file of files) {
    const source = await readFile(new URL(file, appRoot), 'utf8');
    assert.match(source, /href="\/benchmark"[^>]*data-log="benchmark_opened"/u, file);
  }
});

test('home and report headers link straight to the review challenge', async () => {
  const content = JSON.parse(
    await readFile(new URL('src/content/codevetter.json', appRoot), 'utf8')
  );
  assert.equal(content.hero.primary.href, '/benchmark#review-challenge');
  for (const file of [
    'src/pages/benchmark/optimization.astro',
    'src/pages/unpack/[slug].astro',
    'src/pages/unpack/[slug]/[section].astro',
  ]) {
    const source = await readFile(new URL(file, appRoot), 'utf8');
    const header = source.split('</header>')[0];
    assert.match(
      header,
      /href="\/benchmark#review-challenge"[^>]*data-log="benchmark_opened"/u,
      file
    );
  }
});

test('Repo Unpack reports lead to the same local scan in HTML and Markdown', async () => {
  const files = [
    'src/pages/unpack/[slug].astro',
    'src/pages/download.astro',
    'src/data/agent-markdown.ts',
    'src/data/first-check.ts',
  ];
  const [overview, download, markdown, example] = await Promise.all(
    files.map((file) => readFile(new URL(file, appRoot), 'utf8'))
  );
  assert.match(
    overview,
    /href="\/download#repo-unpack" data-log="repo_unpack_scan_guide_opened">Run Repo Unpack/u
  );
  assert.match(download, /id="repo-unpack"[\s\S]*?<code>\{repoUnpack.command\}<\/code>/u);
  assert.ok(download.includes('href="#repo-unpack"'));
  assert.match(markdown, /const unpackBody =[\s\S]*?\/download#repo-unpack/u);
  assert.match(markdown, /\$\{repoUnpack\.command\}/u);
  assert.ok(
    example.includes(
      '/Applications/CodeVetter.app/Contents/MacOS/codevetter unpack --operation scan --repo . --json'
    )
  );
});

test('report sections point at the runnable local check', async () => {
  const source = await readFile(
    new URL('src/pages/unpack/[slug]/[section].astro', appRoot),
    'utf8'
  );
  assert.ok(
    source
      .split('</header>')[0]
      .includes('href="/download#first-check" data-log="verification_recipe_opened"')
  );
  const markdown = await readFile(new URL('src/data/agent-markdown.ts', appRoot), 'utf8');
  assert.ok(
    markdown.includes(
      '[Reproduce a failing test on your Mac](https://codevetter.com/download#first-check)'
    )
  );
  const download = await readFile(new URL('src/pages/download.astro', appRoot), 'utf8');
  assert.match(download, /<h2 id="first-check"/);
  assert.ok(download.includes('download="first-check.mjs"'));
});

test('only the verification guide follows the free install with a separate pilot', async () => {
  const source = await readFile(new URL('src/data/verification-content.ts', appRoot), 'utf8');
  const guide = source
    .split("'/coding-agent-verification': {")[1]
    .split("'/verify-ai-generated-code': {")[0];
  const destination =
    'https://sassmaker.com/?utm_source=codevetter&utm_medium=referral&utm_campaign=verification_pilot#commission-title';
  const shortcut = '#use-the-loop-on-your-next-change';
  assert.ok(
    guide.includes(
      `[Free install and sample report](https://codevetter.com/coding-agent-verification${shortcut})`
    )
  );
  assert.ok(guide.includes(`<a href="${shortcut}">Free install and sample report</a>`));
  assert.equal(guide.split('Read a sample report').length, 3);
  const example = 'Run a failing test and its fix on your Mac';
  assert.ok(guide.includes(`[${example}](https://codevetter.com/download#first-check)`));
  assert.ok(
    guide.includes(
      `<a href="/download#first-check" data-log="verification_recipe_opened">${example}</a>`
    )
  );
  assert.equal(
    guide.match(/\[corpus guide\]\(([^)]+)\)/u)?.[1],
    'https://codevetter.com/docs/development/agent-task-corpus'
  );
  assert.ok(guide.includes('[install CodeVetter](/download).'));
  assert.ok(guide.includes('verification_install_opened'));
  assert.ok(guide.includes(`verification pilot](${destination})`));
  assert.ok(
    guide.includes(
      `href="${destination.replaceAll('&', '&amp;')}" data-log="verification_pilot_opened"`
    )
  );
  assert.ok(
    guide.indexOf('verification_install_opened') < guide.indexOf('verification_pilot_opened')
  );
  assert.equal(source.split('verification_pilot_opened').length, 2);
});

for (const [page, event] of [
  ['/', 'benchmark_opened'],
  ['/benchmark/optimization', 'benchmark_opened'],
  ['/unpack/rails', 'benchmark_opened'],
  ['/unpack/cli', 'repo_unpack_scan_guide_opened'],
  ['/unpack/rails/risk-map', 'benchmark_opened'],
  ['/unpack/rails/risk-map', 'verification_recipe_opened'],
  ['/benchmark', 'benchmark_opened'],
  ['/coding-agent-verification', 'verification_recipe_opened'],
  ['/coding-agent-verification', 'verification_proof_opened'],
  ['/coding-agent-verification', 'verification_install_opened'],
  ['/coding-agent-verification', 'verification_pilot_opened'],
  ['/articles/react-hydration-hidden-root-regression', 'verification_proof_opened'],
  ['/articles/react-hydration-hidden-root-regression', 'verification_recipe_opened'],
  ['/articles/react-hydration-hidden-root-regression', 'verification_install_opened'],
])
  test(`the browser logger attributes ${event} to ${page}`, async () => {
    const listeners = new Map();
    const requests = [];
    const tracked = [];
    const document = {
      visibilityState: 'visible',
      addEventListener: (name, callback) => listeners.set(name, callback),
    };
    const window = { addEventListener() {}, appHealth: { track: (event) => tracked.push(event) } };
    const context = {
      document,
      window,
      navigator: {},
      crypto: { randomUUID: () => 'test-id' },
      Blob,
      location: { pathname: page },
      fetch: async (url, options) => requests.push({ url, options }),
    };
    const logger = await readFile(new URL('../public/app-health-log.js', import.meta.url), 'utf8');
    vm.runInNewContext(logger, context);

    listeners.get('click')({
      target: {
        closest: () => ({
          getAttribute: () => event,
          textContent: 'Inspect published benchmark evidence',
        }),
      },
    });
    await Promise.resolve();

    assert.equal(requests.length, 1);
    const payload = JSON.parse(requests[0].options.body);
    assert.equal(payload.logs[0].event, event);
    assert.equal(payload.logs[0].props.page, page);
    assert.deepEqual(tracked, [event]);
  });

test('newsletter markup and hosted loader require an explicit project key', async () => {
  const footer = await readFile(new URL('../src/components/Footer.astro', import.meta.url), 'utf8');
  const layout = await readFile(new URL('../src/layouts/Layout.astro', import.meta.url), 'utf8');

  assert.match(footer, /import\.meta\.env\.PUBLIC_SAASMAKER_NEWSLETTER_KEY\?\.trim\(\)/u);
  assert.match(footer, /\{newsletterProjectKey && \(/u);
  assert.match(footer, /project-key=\{newsletterProjectKey\}/u);
  assert.match(footer, /kind="newsletter"\s+layout="compact"\s+integrated\s+privacy-url=/u);
  assert.match(layout, /\{newsletterProjectKey && \(/u);
  assert.match(layout, /https:\/\/sassmaker\.com\/newsletter-capture\.js\?v=precise-b0adaa67/u);
  assert.doesNotMatch(`${footer}\n${layout}`, /pk_(?:example|test)/u);
});

test('challenge finish links to the free guide section', async () => {
  const source = await readFile(new URL('src/components/ReviewChallenge.astro', appRoot), 'utf8');
  const summary = source.split('<div class="summary" hidden>')[1].split('</div>')[0];
  const target = '/coding-agent-verification#use-the-loop-on-your-next-change';
  const links = Array.from(summary.matchAll(/href="([^"]+)"/gu), (match) => match[1]);
  assert.deepEqual(links, [target]);
  assert.ok(summary.includes('Free install and sample report'));
});

test('a late clipboard rejection cannot overwrite the next challenge result', async () => {
  const source = await readFile(new URL('src/components/ReviewChallenge.astro', appRoot), 'utf8');
  const script = source.split('<script>')[1].split('</script>')[0];
  const handlers = new Map();
  const status = { textContent: '' };
  const summary = {
    querySelector(selector) {
      if (selector === 'span') return status;
      return { addEventListener: (_, handler) => handlers.set(selector, handler) };
    },
  };
  const cases = Array.from({ length: 5 }, () => ({
    dataset: { answer: '0' },
    querySelectorAll: () => [],
    querySelector: () => ({ focus() {}, addEventListener() {} }),
  }));
  const challenge = {
    querySelector: () => summary,
    querySelectorAll: (selector) => (selector === '.case' ? cases : []),
  };
  const pending = [];
  const context = vm.createContext({
    document: { querySelector: () => challenge },
    navigator: {
      clipboard: {
        writeText: (text) => new Promise((_, reject) => pending.push({ text, reject })),
      },
    },
  });
  vm.runInContext(stripTypeScriptTypes(script), context);
  vm.runInContext('score = 5', context);
  const oldCopy = handlers.get('.share')();
  handlers.get('.retry')();
  pending[0].reject(new Error('late'));
  await oldCopy;
  assert.match(pending[0].text, /5\/5/u);
  assert.equal(status.textContent, '');

  const currentCopy = handlers.get('.share')();
  pending[1].reject(new Error('denied'));
  await currentCopy;
  assert.match(status.textContent, /0\/5/u);
  assert.ok(status.textContent.endsWith('https://codevetter.com/benchmark#review-challenge'));
  assert.equal(status.textContent, pending[1].text);
});

test('home and contact link to the optional SaaS Maker sample alongside free support', async () => {
  const content = JSON.parse(
    await readFile(new URL('src/content/codevetter.json', appRoot), 'utf8')
  );
  const links = content.footer.groups.find((group) => group.title === 'Connect').links;
  const sample = links.find((link) => link.label === 'Verification sample');
  const destination =
    'https://sassmaker.com/?utm_source=codevetter&utm_medium=referral&utm_campaign=verification_pilot';
  assert.equal(sample?.href, destination + '&utm_content=home_footer#commission-title');
  assert.ok(links.some((link) => link.href === '/contact'));
  const contact = await readFile(new URL('src/pages/contact.astro', appRoot), 'utf8');
  assert.ok(contact.includes(destination + '&utm_content=contact#commission-title'));
  assert.match(contact, /\$500 USD/);
  assert.match(contact, /https:\/\/github.com\/Codevetter\/codevetter\/issues/);
});
