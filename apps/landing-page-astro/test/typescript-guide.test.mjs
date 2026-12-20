import assert from 'node:assert/strict';
import test from 'node:test';
import { unpackGuide } from '../src/data/unpack-guide.ts';
import reports from '../src/data/unpack-reports.json' with { type: 'json' };

const ts = reports.find((r) => r.slug === 'typescript');

test('the native compiler guide resolves three different cited stages', () => {
  assert.deepEqual(
    reports
      .filter(unpackGuide)
      .map((r) => r.slug)
      .sort(),
    ['rails', 'typescript']
  );
  const guide = unpackGuide(ts);
  assert.deepEqual(
    guide.steps.map((s) => s.href),
    ['find-tsconfig', 'create-program', 'report-diagnostics'].map(
      (id) => `/unpack/typescript/behavior-traces#${id}`
    )
  );
  assert.match(guide.steps[0].claim, /findConfigFile/);
  assert.match(guide.steps[1].claim, /compiler.NewProgram/);
  assert.match(guide.steps[2].claim, /GetSemanticDiagnostics/);
});

test('fall back when the snapshot, identity or cited evidence changes', () => {
  assert.equal(unpackGuide({ ...ts, commit: { sha: 'other' } }), null);
  assert.equal(unpackGuide({ ...ts, repo: 'other/repo' }), null);
  assert.equal(unpackGuide({ ...ts, sections: undefined }), null);
  for (const step of unpackGuide(ts).steps) {
    const copy = structuredClone(ts);
    const claims = copy.sections.behavior_traces.claims;
    const claim = claims.find((c) => c.claim === step.claim);
    claims.push(claim);
    assert.equal(unpackGuide(copy), null);
    claims.pop();
    claim.kind = 'inference';
    assert.equal(unpackGuide(copy), null);
    claim.kind = 'evidence';
    claim.sources = ['another.go'];
    assert.equal(unpackGuide(copy), null);
  }
});
