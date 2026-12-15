type Claim = { claim: string; kind?: string; sources?: string[] };

const traces = [
  {
    id: 'application-boot',
    prefix: 'Application boot order',
    label: 'Rails runs initializers',
    detail: ' when initialize! boots the application.',
  },
  {
    id: 'request-routing',
    prefix: 'Request order after the middleware stack',
    label: 'Journey matches incoming requests',
    detail: ' to routes after middleware runs.',
  },
  {
    id: 'record-insert',
    prefix: 'Insert order',
    label: 'Saving a new Active Record object',
    detail: ' follows the create path to a database insert.',
  },
];

export function railsGuide(report: {
  slug: string;
  repo: string;
  commit: { sha: string };
  sections?: { behavior_traces?: { claims?: Claim[] } };
}) {
  // The guide describes this snapshot only. A refreshed scan needs fresh evidence.
  if (
    report.slug !== 'rails' ||
    report.repo !== 'rails/rails' ||
    report.commit.sha !== 'be63fd9b4449505b90038acb9d51c88c02694e7e'
  )
    return null;

  const steps = traces.map(({ id, prefix, label, detail }) => ({
    id,
    label,
    detail,
    href: `/unpack/rails/behavior-traces#${id}`,
    claim: report.sections?.behavior_traces?.claims?.find(
      (c) => c.kind === 'evidence' && c.sources?.length && c.claim.startsWith(prefix)
    )?.claim,
  }));
  if (!steps.every((step) => step.claim)) return null;

  return {
    title: 'Ruby on Rails internals — boot, routing and inserts',
    description:
      'Trace Rails initialization, request routing through Journey and Active Record inserts in the Ruby on Rails source at commit be63fd9.',
    steps,
  };
}
