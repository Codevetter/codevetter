import assert from 'node:assert/strict';
import test from 'node:test';

const releases = 'https://github.com/Codevetter/codevetter/releases';
const name = 'CodeVetter-2.3.4-arm64.dmg';
const url = `${releases}/download/v2.3.4/${name}`;
const dmg = { name, browser_download_url: url, state: 'uploaded', size: 123 };
const stable = {
  tag_name: 'v2.3.4',
  draft: false,
  prerelease: false,
  html_url: `${releases}/tag/v2.3.4`,
  assets: [dmg],
};

let sequence = 0;
async function build(t, feed) {
  const request = t.mock.method(globalThis, 'fetch', async () => Response.json(feed));
  try {
    const result = await import(`../src/data/release.ts?fixture=${sequence++}`);
    assert.equal(request.mock.callCount(), 1);
    assert.equal(
      request.mock.calls[0].arguments[0],
      'https://api.github.com/repos/Codevetter/codevetter/releases?per_page=50'
    );
    return result;
  } finally {
    request.mock.restore();
  }
}

test('one verified Apple silicon installer and a distinct release page', async (t) => {
  const { publishedRelease, currentReleaseUrl } = await build(t, [
    { ...stable, draft: true, assets: [] },
    { ...stable, prerelease: true, assets: [] },
    stable,
  ]);
  assert.equal(publishedRelease.installerUrl, url);
  assert.equal(publishedRelease.installer, name);
  assert.equal(currentReleaseUrl, stable.html_url);
});

test('no speculative download or stale older build if the first stable release is unsafe', async (t) => {
  const invalid = [
    null,
    {},
    [],
    [null],
    [{ ...stable, assets: null }],
    [{ ...stable, html_url: 'https://github.com/example/repo/releases/tag/v2.3.4' }],
    [{ ...stable, tag_name: 'v2.3.4/../v1' }],
    ...[[], [null], [dmg, dmg], [dmg, { ...dmg, name: 'other.dmg' }]].map((assets) => [
      { ...stable, assets },
      stable,
    ]),
    ...[
      { state: 'starter' },
      { size: 0 },
      { name: 'CodeVetter-2.3.4-x64.dmg' },
      { name: 'CodeVetter-2.3.5-arm64.dmg' },
      ...[
        url.replace('github.com', 'github.com.example'),
        url.replace('Codevetter/', 'elsewhere/'),
        url.replace('v2.3.4', 'v0.0.1'),
        url + '?redirect=true',
        url + '.exe',
        null,
      ].map((browser_download_url) => ({ browser_download_url })),
    ].map((patch) => [{ ...stable, assets: [{ ...dmg, ...patch }] }]),
  ];
  for (const feed of invalid) {
    const result = await build(t, feed);
    assert.equal(result.publishedRelease, null, JSON.stringify(feed));
    assert.equal(result.currentReleaseUrl, releases);
  }
});
