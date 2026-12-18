import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import vm from 'node:vm';

const appRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const dist = path.resolve(appRoot, process.argv[2] ?? 'dist');
const origin = 'https://codevetter.com';

function canonicalUrl(value) {
  const url = new URL(value, origin);
  url.hash = '';
  url.search = '';
  if (url.pathname !== '/') url.pathname = url.pathname.replace(/\/+$/, '');
  return url.toString();
}

function isPublishedUrlCanonical(value) {
  const url = new URL(value, origin);
  return url.pathname === '/' || url.pathname === '/docs/' || value === canonicalUrl(value);
}

function localFile(value) {
  const url = new URL(value, origin);
  const pathname = decodeURIComponent(url.pathname).replace(/^\/+/, '');
  return path.join(dist, pathname || 'index.md');
}

function readableMarkdown(value) {
  const file = localFile(value);
  return fs.existsSync(file) && fs.readFileSync(file, 'utf8').trimStart().startsWith('#');
}

const sitemap = fs.readFileSync(path.join(dist, 'sitemap-0.xml'), 'utf8');
const routes = [...sitemap.matchAll(/<loc>\s*([^<]+)\s*<\/loc>/g)].map((match) => match[1]);
const routeSet = new Set(routes.map(canonicalUrl));
const failures = [];

// A drag-to-Applications install does not put codevetter on a fresh shell PATH.
const firstCommand =
  'PATH="/Applications/CodeVetter.app/Contents/MacOS:$PATH" node "$HOME/Downloads/first-check.mjs"';
for (const asset of ['index.html', 'download.html', 'download.md']) {
  const content = decodeEntities(fs.readFileSync(path.join(dist, asset), 'utf8'));
  if (!content.includes(firstCommand))
    failures.push(`Missing bundled first-check command in ${asset}`);
  if (asset === 'index.html') {
    const installSection = content.match(
      /<section\b[^>]*\bid="download"[^>]*>([\s\S]*?)<\/section>/g
    );
    if (installSection?.length !== 1 || !installSection[0].includes('href="/download#install"')) {
      failures.push('Legacy /#download must lead to the installation action');
    }
    continue;
  }
  for (const expected of [
    'Git and Node.js 24',
    'broken.json',
    'fixed.json',
    'passed_with_limits',
  ]) {
    if (!content.includes(expected)) failures.push(`Missing ${expected} in ${asset}`);
  }
  if (
    !/github\.com\/Codevetter\/codevetter\/blob\/[a-f0-9]{40}\/examples\/first-check\.mjs/.test(
      content
    )
  ) {
    failures.push(`Missing pinned sample in ${asset}`);
  }
}

// Keep the action and its Markdown mirror honest even on an offline build.
const downloadPage = fs.readFileSync(path.join(dist, 'download.html'), 'utf8');
const downloadMarkdown = fs.readFileSync(path.join(dist, 'download.md'), 'utf8');
const samplePath = '/examples/first-check.mjs';
const sample = fs.readFileSync(path.join(dist, samplePath));
if (
  createHash('sha256').update(sample).digest('hex') !==
    '117d7efbd3e6dc72a9e4a9e1788288f24ee2d7dabd775d454053e8d2153dd1b3' ||
  !sample.equals(fs.readFileSync(path.join(appRoot, '../..', samplePath))) ||
  !decodeEntities(downloadPage).includes(`<code>${sample.toString()}</code>`) ||
  !downloadPage.includes('href="/examples/first-check.mjs" download="first-check.mjs"') ||
  !downloadMarkdown.includes(`](${origin}${samplePath})`)
) {
  failures.push('Verify the sample preview, download and Markdown against the pinned GitHub source');
}
const buttons = downloadPage.match(/<a\b[^>]*data-log="download\.release"[^>]*>[^<]*<\/a>/g) ?? [];
const releases = 'https://github.com/Codevetter/codevetter/releases';
const button = buttons[0] ?? '';
const version = button.match(/Download v(\d+\.\d+\.\d+)/)?.[1];
const action = version
  ? `${releases}/download/v${version}/CodeVetter-${version}-arm64.dmg`
  : releases;
const label = version ? `Download v${version}` : 'View GitHub Releases';
if (
  buttons.length !== 1 ||
  !button.includes(`href="${action}"`) ||
  !button.includes(label) ||
  !downloadMarkdown.includes(`[${label}](${action})`)
)
  failures.push(
    'Download action must match the installer or labelled Releases fallback in Markdown'
  );
if (version) {
  const notes = `${releases}/tag/v${version}`;
  if (
    !downloadPage.includes(`href="${notes}"`) ||
    !downloadPage.includes('Release notes') ||
    !downloadMarkdown.includes(`[Release notes](${notes})`)
  ) {
    failures.push('The direct installer must keep separate release notes');
  }
}

// Only the existing guide links to the optional service. Keep the internal jump untracked.
const guide = fs.readFileSync(path.join(dist, 'coding-agent-verification.html'), 'utf8');
const shortcut = guide.indexOf('href="#use-the-loop-on-your-next-change"');
const target = guide.indexOf('id="use-the-loop-on-your-next-change"');
const install = guide.indexOf('data-log="verification_install_opened"');
const pilot = guide.indexOf('data-log="verification_pilot_opened"');
if (
  shortcut < 0 ||
  target <= shortcut ||
  install <= target ||
  pilot <= install ||
  guide.match(/data-log="verification_pilot_opened"/g)?.length !== 1
) {
  failures.push('Guide shortcut must reach the free install before the optional pilot');
}

// The shared header and the separate optimization CTA should open the guide in one click.
for (const asset of ['unpack/cli.html', 'optimize.html']) {
  const html = fs.readFileSync(path.join(dist, asset), 'utf8');
  const links = html.match(/<a\b[^>]*>/g) ?? [];
  const intents = links.filter((link) => link.includes('data-log="download.intent"'));
  if (intents.length !== 1 || !intents[0].includes('href="/download"')) {
    failures.push(`Missing direct download.intent link in ${asset}`);
  }
  if (
    asset === 'optimize.html' &&
    !/<a\b[^>]*href="\/download"[^>]*>\s*Download CodeVetter\s*<\/a>/.test(html)
  ) {
    failures.push('The optimization download action must open /download');
  }
}

// Question and answer URLs are public citations. Check the generated HTML and Markdown together.
const exerciseHtml = fs.readFileSync(path.join(dist, 'benchmark.html'), 'utf8');
const exerciseMarkdown = fs.readFileSync(path.join(dist, 'benchmark.md'), 'utf8');
for (const [review, pr, answer] of [
  ['3646349056', 47723, 'B'],
  ['3650200676', 47991, 'A'],
  ['3648135740', 47856, 'C'],
  ['3649829225', 47923, 'A'],
  ['3648153850', 47854, 'B'],
]) {
  const source = `https://github.com/github/gh-aw/pull/${pr}#discussion_r${review}`;
  if (!exerciseHtml.includes(`href="${source}"`) || !exerciseMarkdown.includes(source))
    failures.push(`Missing original review ${source}`);
  for (const id of [`question-${review}`, `answer-${review}`]) {
    if (
      exerciseHtml.split(`id="${id}"`).length !== 2 ||
      !exerciseMarkdown.includes(`${origin}/benchmark#${id}`)
    )
      failures.push(`Missing or ambiguous exercise citation ${id}`);
  }
  if (!exerciseMarkdown.includes(`[Answer ${answer}](${origin}/benchmark#answer-${review})`))
    failures.push(`Unexpected answer key for review ${review}`);
}

// The Precise footer assets are shipped from Astro's public directory. Verify
// the actual deployment bundle, not only the source tree, so a future copy or
// build change cannot silently drop or alter its local art/font files.
for (const [assetPath, provenancePath] of [
  ['footer-art/codevetter-evidence-workbench-v1.webp', 'footer-art/provenance.json'],
  ['fonts/fleet-footer-precise-v1/geist.woff2', 'fonts/fleet-footer-precise-v1/provenance.json'],
  [
    'fonts/fleet-footer-precise-v1/geistmono.woff2',
    'fonts/fleet-footer-precise-v1/provenance.json',
  ],
  [
    'fonts/fleet-footer-precise-v1/newsreader.woff2',
    'fonts/fleet-footer-precise-v1/provenance.json',
  ],
  ['fonts/fleet-footer-precise-v1/geist-OFL.txt', 'fonts/fleet-footer-precise-v1/provenance.json'],
  [
    'fonts/fleet-footer-precise-v1/geistmono-OFL.txt',
    'fonts/fleet-footer-precise-v1/provenance.json',
  ],
  [
    'fonts/fleet-footer-precise-v1/newsreader-OFL.txt',
    'fonts/fleet-footer-precise-v1/provenance.json',
  ],
]) {
  const artifact = path.join(dist, assetPath);
  const provenanceFile = path.join(dist, provenancePath);
  if (!fs.existsSync(artifact) || !fs.existsSync(provenanceFile)) {
    failures.push(`Precise footer bundle is missing ${assetPath} or its provenance`);
    continue;
  }
  const bytes = fs.readFileSync(artifact);
  const digest = createHash('sha256').update(bytes).digest('hex');
  const provenance = JSON.parse(fs.readFileSync(provenanceFile, 'utf8'));
  const assetName = path.basename(assetPath);
  const font = provenance.fonts?.find(
    (entry) => entry.asset === assetName || entry.license === assetName
  );
  const isLicense = font?.license === assetName;
  const expectedHash = provenance.sha256 ?? (isLicense ? font?.licenseSha256 : font?.sha256);
  const expectedBytes = provenance.bytes ?? (isLicense ? font?.licenseBytes : font?.bytes);
  if (digest !== expectedHash || bytes.length !== expectedBytes) {
    failures.push(`Precise footer bundle bytes do not match provenance for ${assetPath}`);
  }
}
const builtLandingHtml = fs.readFileSync(path.join(dist, 'index.html'), 'utf8');
const builtJsonLdScripts = [
  ...builtLandingHtml.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script\b[^>]*>/gi),
].filter((match) => /\btype\s*=\s*(["'])application\/ld\+json\1/i.test(match[1]));
if (builtJsonLdScripts.length !== 1) {
  failures.push(
    `Built landing page must contain exactly one complete JSON-LD script; found ${builtJsonLdScripts.length}`
  );
} else {
  try {
    JSON.parse(builtJsonLdScripts[0][2]);
    console.log('PASS built landing page contains one parseable JSON-LD script');
  } catch {
    failures.push('Built landing page JSON-LD script does not contain valid JSON');
  }
}
for (const required of ['data-fleet-footer="studio"', 'data-catalog-id="codevetter"']) {
  if (!builtLandingHtml.includes(required))
    failures.push(`Built landing page is missing ${required}`);
}
const builtScriptTags = [...builtLandingHtml.matchAll(/<script\b[^>]*>/gi)].map(
  (match) => match[0]
);
for (const name of ['project-strip', 'ai-chat-footer']) {
  const count = builtScriptTags.filter((tag) =>
    new RegExp(`src="[^"]*${name}\\.js(?:\\?[^"]*)?"`).test(tag)
  ).length;
  if (count !== 0)
    failures.push(`Built landing page contains ${count} ${name} loaders; expected none`);
}

const aiCatalog = JSON.parse(
  fs.readFileSync(path.join(dist, '.well-known', 'ai-catalog.json'), 'utf8')
);
if (aiCatalog.specVersion !== '1.0' || !Array.isArray(aiCatalog.entries)) {
  failures.push('/.well-known/ai-catalog.json is not an AI Catalog 1.0 document');
}
for (const entry of aiCatalog.entries ?? []) {
  if (
    typeof entry?.identifier !== 'string' ||
    typeof entry?.displayName !== 'string' ||
    typeof entry?.type !== 'string' ||
    typeof entry?.url !== 'string' ||
    new URL(entry.url, origin).origin !== origin
  ) {
    failures.push(`${entry?.identifier ?? 'unnamed'}: AI Catalog entry is incomplete or external`);
  }
}

const skillsIndex = JSON.parse(
  fs.readFileSync(path.join(dist, '.well-known', 'agent-skills', 'index.json'), 'utf8')
);
for (const skill of skillsIndex.skills ?? []) {
  const skillFile = localFile(skill.url);
  if (
    typeof skill?.name !== 'string' ||
    typeof skill?.description !== 'string' ||
    skill?.type !== 'text/markdown' ||
    !fs.existsSync(skillFile)
  ) {
    failures.push(`${skill?.name ?? 'unnamed'}: skill discovery entry is incomplete`);
    continue;
  }
  const skillBytes = fs.readFileSync(skillFile);
  const digest = `sha256:${createHash('sha256').update(skillBytes).digest('hex')}`;
  if (skill.digest !== digest) {
    failures.push(`${skill.name}: skill digest does not match the published SKILL.md`);
  }
  const skillSource = skillBytes.toString('utf8');
  if (!skillSource.startsWith('---\n') || !skillSource.includes(`\nname: ${skill.name}\n`)) {
    failures.push(`${skill.name}: published SKILL.md metadata does not match discovery`);
  }
}
if (!Array.isArray(skillsIndex.skills) || skillsIndex.skills.length === 0) {
  failures.push('/.well-known/agent-skills/index.json contains no skills');
}

// Verify both sitemap indexes resolve to checked-in build output. The docs
// sitemap is merged after Astro builds the landing sitemap.
const sitemapIndex = fs.readFileSync(path.join(dist, 'sitemap-index.xml'), 'utf8');
const indexEntries = [...sitemapIndex.matchAll(/<loc>\s*([^<]+)\s*<\/loc>/g)].map(
  (match) => match[1]
);
const legacySitemap = fs.readFileSync(path.join(dist, 'sitemap.xml'), 'utf8');
const legacyEntries = [...legacySitemap.matchAll(/<loc>\s*([^<]+)\s*<\/loc>/g)].map(
  (match) => match[1]
);
if (indexEntries.length === 0) {
  failures.push('sitemap-index.xml contains no sitemap entries');
}
for (const entry of indexEntries) {
  const entryUrl = new URL(entry, origin);
  const sitemapFile = path.join(dist, decodeURIComponent(entryUrl.pathname).replace(/^\/+/, ''));
  if (entryUrl.origin !== origin || !entryUrl.pathname.endsWith('.xml')) {
    failures.push(`${entry}: sitemap-index entry is not a same-origin XML sitemap`);
  } else if (!fs.existsSync(sitemapFile)) {
    failures.push(`${entry}: sitemap-index entry has no local build output`);
  }
}
if (JSON.stringify(legacyEntries) !== JSON.stringify(indexEntries)) {
  failures.push('sitemap.xml does not mirror sitemap-index.xml entries');
}

for (const route of routes) {
  const url = new URL(route);
  const markdown =
    url.pathname === '/' ? `${origin}/index.md` : `${origin}${url.pathname.replace(/\/+$/, '')}.md`;
  if (!readableMarkdown(markdown)) {
    failures.push(`${url.pathname}: no readable Markdown at ${new URL(markdown).pathname}`);
  }
}

const catalog = JSON.parse(fs.readFileSync(path.join(dist, 'api-ai.json'), 'utf8'));
const surfaces = Array.isArray(catalog.surfaces) ? catalog.surfaces : [];
const catalogRouteSet = new Set();

for (const surface of surfaces) {
  const id = String(surface?.id ?? 'unnamed');
  if (typeof surface?.url !== 'string' || typeof surface?.md !== 'string') {
    failures.push(`${id}: catalog surface is missing url or md`);
    continue;
  }
  const route = new URL(surface.url, origin);
  const markdown = new URL(surface.md, origin);
  if (route.origin !== origin || markdown.origin !== origin) {
    failures.push(`${id}: catalog route or Markdown target is not same-origin`);
    continue;
  }
  catalogRouteSet.add(canonicalUrl(route));
  if (!isPublishedUrlCanonical(surface.url)) {
    failures.push(`${id}: catalog URL is not canonical`);
  }
  if (!routeSet.has(canonicalUrl(route))) {
    failures.push(`${id}: catalog route is absent from the public sitemap`);
  }
  if (!readableMarkdown(markdown)) {
    failures.push(`${id}: Markdown target is not readable`);
  }
}

for (const route of routeSet) {
  if (!catalogRouteSet.has(route)) {
    failures.push(`${new URL(route).pathname}: public sitemap route is absent from /api/ai`);
  }
}

if (routes.length === 0) failures.push('public sitemap contains no routes');
if (surfaces.length === 0) failures.push('/api/ai contains no surfaces');

// ── Privacy surface parity (#254) ──────────────────────────────────────────
// /privacy and /privacy.md used to be two hand-maintained copies and drifted:
// the Markdown surface — the one an LLM retriever fetches — silently lost the
// last-updated date and the named provider list. Both are now projected from
// src/data/privacy.ts. These checks fail the build if anyone re-forks them.

function decodeEntities(value) {
  return value
    .replaceAll(/&#(\d+);/g, (_, code) => String.fromCodePoint(Number(code)))
    .replaceAll('&nbsp;', ' ')
    .replaceAll('&quot;', '"')
    .replaceAll('&lt;', '<')
    .replaceAll('&gt;', '>')
    .replaceAll('&amp;', '&');
}

/** Readable text of an HTML document, with markup, scripts, and styles removed. */
function htmlToText(html) {
  const stripped = html
    .replaceAll(/<(script|style)\b[^>]*>[\s\S]*?<\/\1>/gi, ' ')
    .replaceAll(/<[^>]+>/g, ' ');
  return decodeEntities(stripped).replaceAll(/\s+/g, ' ').trim();
}

/** Plain text of one Markdown block: bullet markers, bold, and code spans removed. */
function markdownToText(block) {
  return block
    .replace(/^[-*]\s+/, '')
    .replace(/^#+\s+/, '')
    .replaceAll('**', '')
    .replaceAll('`', '')
    .replaceAll(/\s+/g, ' ')
    .trim();
}

const privacyMarkdownFile = path.join(dist, 'privacy.md');
const privacyHtmlFile = path.join(dist, 'privacy.html');
let privacyProviderList = null;

if (!fs.existsSync(privacyMarkdownFile) || !fs.existsSync(privacyHtmlFile)) {
  failures.push('privacy parity: /privacy.md or /privacy.html is missing from the build');
} else {
  const privacyMarkdown = fs.readFileSync(privacyMarkdownFile, 'utf8');
  const privacyText = htmlToText(fs.readFileSync(privacyHtmlFile, 'utf8'));
  // Check the website section separately from the native App Health disclosure.
  const website = privacyMarkdown.split('## Public website analytics')[1]?.split('## ')[0] ?? '';
  for (const [name, loader] of [
    ['PostHog', 'posthog.init('],
    ['App Health', 'health.sassmaker.com/tracker.js'],
    ['Microsoft Clarity', 'clarity.ms/tag/'],
  ]) {
    if (
      website.includes(name) !== builtLandingHtml.includes(loader) ||
      website.includes(name) !== exerciseHtml.includes(loader)
    ) {
      failures.push(`Website disclosure and landing or benchmark loaders disagree on ${name}`);
    }
  }

  // Compare only the policy body: drop the `# title` / `> Canonical page:`
  // preamble and the shared "Public product links" footer that page() appends.
  const body = privacyMarkdown
    .replace(/^[\s\S]*?^(?:> Canonical page:|Canonical:).*$/m, '')
    .split('\n## Public product links')[0];

  const claims = body
    .split(/\n{2,}/)
    .flatMap((block) => block.split('\n'))
    .map(markdownToText)
    .filter((claim) => claim.length > 0);

  // Compare with whitespace removed: inline markup (`<code>`, `<strong>`)
  // makes the HTML side gain spaces the Markdown side has no reason to carry.
  const squash = (value) => value.replaceAll(/\s+/g, '');
  const squashedPrivacyText = squash(privacyText);

  if (claims.length < 8) {
    failures.push(
      `privacy parity: /privacy.md carries only ${claims.length} claims; expected the full policy`
    );
  }
  for (const claim of claims) {
    if (!squashedPrivacyText.includes(squash(claim))) {
      failures.push(
        `privacy parity: /privacy.md states a claim absent from /privacy — "${claim.slice(0, 90)}"`
      );
    }
  }

  const lastUpdated = privacyMarkdown.match(/Last updated: (\d{4}-\d{2}-\d{2})\./);
  if (!lastUpdated) {
    failures.push('privacy parity: /privacy.md carries no "Last updated: YYYY-MM-DD." line');
  } else if (!privacyText.includes(`Last updated: ${lastUpdated[1]}.`)) {
    failures.push(
      `privacy parity: /privacy dates the policy differently from /privacy.md (${lastUpdated[1]})`
    );
  }

  // The provider list is the second fact the Markdown surface used to drop,
  // and the comparison pages quote the sentence verbatim. Treat the list in
  // /privacy.md as canonical and require every other surface to match it.
  const providers = privacyMarkdown.match(/whichever provider \(([^)]+)\)/);
  if (providers) {
    privacyProviderList = providers[1];
  } else {
    failures.push('privacy parity: /privacy.md no longer names the model providers');
  }
}

// ── Analytics loader regression ────────────────────────────────────────────
// The landing used to load https://us.i.posthog.com/array.js, which PostHog
// retired to a 404. With the SDK never starting, the custom _phq queue was
// never consumed and posthog.init threw, silently dropping every page_view.
const landingHtml = fs.readFileSync(path.join(dist, 'index.html'), 'utf8');
const analyticsScript = [...landingHtml.matchAll(/<script\b[^>]*>([\s\S]*?)<\/script\b[^>]*>/gi)]
  .map((match) => match[1])
  .find((source) => source.includes('posthog.init('));
if (!analyticsScript) {
  failures.push('PostHog loader inline bootstrap is missing');
} else {
  const insertedScripts = [];
  const document = {
    createElement: () => ({}),
    getElementsByTagName: () => [
      { parentNode: { insertBefore: (script) => insertedScripts.push(script) } },
    ],
  };
  const window = { document };
  window.window = window;
  try {
    vm.runInNewContext(analyticsScript, window, { timeout: 1_000 });
  } catch (error) {
    failures.push(`PostHog loader bootstrap failed in a browser-like runtime: ${error.message}`);
  }

  if (insertedScripts.length !== 1) {
    failures.push(
      `PostHog loader inserted ${insertedScripts.length} scripts; expected exactly one`
    );
  } else {
    const [script] = insertedScripts;
    if (script.src !== 'https://us-assets.i.posthog.com/static/array.js') {
      failures.push(`PostHog loader generated an unexpected script URL: ${script.src ?? 'none'}`);
    }
    if (
      script.type !== 'text/javascript' ||
      script.async !== true ||
      script.crossOrigin !== 'anonymous'
    ) {
      failures.push('PostHog loader script is missing its async JavaScript CORS attributes');
    }
  }
  const init = window.posthog?._i?.[0];
  if (!init || init[0] !== 'phc_qgiAarw4Co4pw9fz3Fxj4UJaHmqzFetqs4JrXhGc35Nd') {
    failures.push('PostHog loader did not queue the expected init call');
  } else if (
    init[1]?.api_host !== 'https://us.i.posthog.com' ||
    init[1]?.capture_pageview !== false ||
    init[1]?.autocapture !== false ||
    typeof init[1]?.loaded !== 'function'
  ) {
    failures.push('PostHog loader queued incomplete init options');
  } else {
    const captures = [];
    init[1].loaded({ capture: (...args) => captures.push(args) });
    if (
      captures.length !== 1 ||
      captures[0][0] !== 'page_view' ||
      captures[0][1]?.project_id !== 'codevetter'
    ) {
      failures.push('PostHog loader did not capture the expected page_view payload');
    }
  }
}

if (privacyProviderList) {
  const quotedProviders = /whichever provider \(([^)]+)\)/g;
  const walk = (dir) =>
    fs.readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) return walk(full);
      return /\.(html|md|txt)$/.test(entry.name) ? [full] : [];
    });
  for (const file of walk(dist)) {
    const source = decodeEntities(fs.readFileSync(file, 'utf8'));
    for (const [, quoted] of source.matchAll(quotedProviders)) {
      if (quoted !== privacyProviderList) {
        failures.push(
          `privacy parity: ${path.relative(dist, file)} misquotes the provider list as "${quoted}" (privacy says "${privacyProviderList}")`
        );
      }
    }
  }
}

if (failures.length > 0) {
  console.error(failures.join('\n'));
  process.exit(1);
}

console.log(`PASS ${routes.length}/${routes.length} sitemap routes have readable Markdown`);
console.log(
  `PASS ${indexEntries.length} sitemap-index entr${indexEntries.length === 1 ? 'y' : 'ies'} resolve to local sitemap files`
);
console.log(`PASS sitemap.xml mirrors the canonical sitemap index`);
console.log(
  `PASS ${surfaces.length}/${routes.length} API catalog surfaces cover every sitemap route and are readable`
);
console.log(
  `PASS ${skillsIndex.skills.length} published skill digest and ${aiCatalog.entries.length} AI Catalog entries`
);
console.log(`PASS /privacy and /privacy.md state the same claims, date, and provider list`);

await import('./check-markdown-runtime.mjs');
await import('./check-static-asset-routing.mjs');
