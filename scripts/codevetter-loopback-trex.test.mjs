import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import test from 'node:test';

const cargoArgs = [
  'test',
  '--locked',
  '--manifest-path',
  'crates/codevetter-core/Cargo.toml',
  '--features',
  'browser-agent',
];

function runCargoTest(targetArgs) {
  const result = spawnSync(
    'cargo',
    [...cargoArgs, ...targetArgs],
    {
      cwd: process.cwd(),
      encoding: 'utf8',
      maxBuffer: 8 * 1024 * 1024,
      timeout: 180_000,
    },
  );

  assert.equal(result.error, undefined, result.error?.message);
  assert.equal(
    result.status,
    0,
    `${result.stdout}\n${result.stderr}`.trim(),
  );
}

test('loopback redirect and browser request policies', () => {
  runCargoTest(['--lib', 'loopback_']);
});

test('CLI requires explicit local range mode', () => {
  runCargoTest([
    '--bin',
    'codevetter',
    'parser_defaults_to_current_repo_and_requires_one_source',
  ]);
});
