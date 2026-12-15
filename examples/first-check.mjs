// Run with Node.js 24+, Git and the CodeVetter CLI. No package install required.
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const root = mkdtempSync(join(tmpdir(), 'codevetter-first-check-'));
const cwd = join(root, 'repo');
mkdirSync(cwd);
console.log('Sample and receipts:', root);

// A caller running from a Git hook may already have a working tree and index set.
const env = { ...process.env, CODEVETTER_USAGE_CLASS: 'qa' };
for (const key of Object.keys(env)) if (key.startsWith('GIT_')) delete env[key];
function git(...args) {
  return execFileSync('git', args, { cwd, env, encoding: 'utf8' }).trim();
}
function commit(expression, message) {
  writeFileSync(join(cwd, 'settings.mjs'), `export const enabled = value => ${expression};\n`);
  git('add', 'settings.mjs', 'settings.test.mjs');
  git(
    '-c',
    'user.name=CodeVetter Example',
    '-c',
    'user.email=demo@example.invalid',
    'commit',
    '--no-gpg-sign',
    '-qm',
    message
  );
}

function verify(label, expected, exit) {
  const run = spawnSync(
    'codevetter',
    [
      'check',
      '--range',
      'HEAD^..HEAD',
      '--tests-only',
      '--agent',
      'codex',
      '--task',
      'Preserve explicit false and default missing settings to true',
      '--test-adapter',
      'node-test',
      '--test-target',
      'settings.test.mjs',
      '--json',
    ],
    { cwd, env, encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] }
  );
  if (run.error?.code === 'ENOENT') {
    throw new Error(
      'Install the CodeVetter CLI and add its directory to PATH before running the sample.'
    );
  }
  if (run.error) throw run.error;
  if (!run.stdout) throw new Error('CodeVetter returned no receipt. Check the CLI installation.');
  const receipt = JSON.parse(run.stdout);
  writeFileSync(join(root, label + '.json'), run.stdout);
  assert.equal(receipt.schema_version, 'codevetter.local-check/v1');
  assert.equal(
    receipt.verdict,
    expected,
    `Unexpected result. Inspect ${join(root, label + '.json')}`
  );
  assert.equal(run.status, exit);
  const { correctness, review, performance } = receipt.stages;
  const { selection } = correctness.evidence.capture;
  assert.equal(selection.target, 'settings.test.mjs');
  assert.equal(receipt.source.head_sha, git('rev-parse', 'HEAD'));
  assert.equal(receipt.source.base_sha, git('rev-parse', 'HEAD^'));
  assert.deepEqual(receipt.source.changed_paths, ['settings.mjs']);
  assert.equal(review.status, 'skipped');
  assert.equal(performance.status, 'skipped');
  assert.equal(selection.complete, true);
  assert.equal(selection.executed_tests, 2);
  assert.equal(selection.counts.passed, exit === 1 ? 1 : 2);
  if (exit === 1) {
    assert.ok(
      correctness.evidence.observed.some(
        (item) => item.kind === 'test_failure' && item.summary.includes('preserve explicit false')
      )
    );
  }
  console.log(label, receipt.verdict, selection.counts.passed, 'of 2 tests passed', receipt.run_id);
}

git('init', '-q');
writeFileSync(
  join(cwd, 'settings.test.mjs'),
  `import assert from 'node:assert/strict';
import test from 'node:test';
import { enabled } from './settings.mjs';

test('preserve explicit false', () => assert.equal(enabled(false), false));
test('default to true', () => assert.equal(enabled(), true));
`
);
commit('value === undefined ? true : value', 'Start with an explicit default');
commit('value || true', 'Introduce a truthiness regression');
verify('broken', 'failed', 1);
commit('value ?? true', 'Preserve explicit false');
verify('fixed', 'passed_with_limits', 0);
