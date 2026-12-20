import assert from 'node:assert/strict';
import test from 'node:test';
import { railsGuide } from '../src/data/unpack-guide.ts';
import reports from '../src/data/unpack-reports.json' with { type: 'json' };

const rails = reports.find((report) => report.slug === 'rails');

test('only the pinned Rails guide links boot, routing and insert claims to their cited sources', () => {
  assert.deepEqual(
    reports.filter(railsGuide).map((report) => report.repo),
    ['rails/rails']
  );
  const guide = railsGuide(rails);
  const evidence = [
    [
      'application-boot',
      /initialize!.*calls run_initializers/,
      'railties/lib/rails/application.rb#L470-L481',
    ],
    [
      'request-routing',
      /after the middleware stack: RouteSet#call.*Journey::Router#serve -> recognize/,
      'actionpack/lib/action_dispatch/routing/route_set.rb#L46-L66',
    ],
    [
      'record-insert',
      /Model#save -> create_or_update -> _create_record .* -> _insert_record/,
      'activerecord/lib/active_record/persistence.rb#L358-L419',
    ],
  ];
  assert.equal(guide.steps.length, evidence.length);
  for (const [index, [id, expected, source]] of evidence.entries()) {
    const step = guide.steps[index];
    assert.equal(step.href, `/unpack/rails/behavior-traces#${id}`);
    assert.match(step.claim, expected);
    const matches = rails.sections.behavior_traces.claims.filter((c) => c.claim === step.claim);
    assert.equal(matches.length, 1);
    assert.ok(matches[0].sources.includes(source));
  }
});

test('a new scan or a missing citation falls back to the regular report', () => {
  assert.equal(railsGuide({ ...rails, commit: { sha: 'different' } }), null);
  const copy = structuredClone(rails);
  copy.sections.behavior_traces.claims.find((c) => c.claim.startsWith('Insert order')).sources = [];
  assert.equal(railsGuide(copy), null);
});
