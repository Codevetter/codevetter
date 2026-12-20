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
    heading: 'Ruby on Rails internals',
    title: 'Ruby on Rails internals — boot, routing and inserts',
    description:
      'Trace Rails initialization, request routing through Journey and Active Record inserts in the Ruby on Rails source at commit be63fd9.',
    steps,
  };
}

const compilerSteps = [
  {
    id: 'find-tsconfig',
    prefix: 'Compile flow order:',
    source: 'tsc/internal/execute/tsc.go#L122-267',
    label: 'Find tsconfig.json',
    detail: ' from the working directory.',
  },
  {
    id: 'create-program',
    prefix: 'performCompilation:',
    source: 'tsc/internal/execute/tsc.go#L345-392',
    label: 'Build the program',
    detail: ' with compiler.NewProgram.',
  },
  {
    id: 'report-diagnostics',
    prefix: 'Emit path:',
    source: 'tsc/internal/execute/tsc/emit.go#L46-140',
    label: 'Follow diagnostics',
    detail: ' through checking and emit.',
  },
];

export function unpackGuide(report: Parameters<typeof railsGuide>[0]) {
  if (report.slug !== 'typescript') return railsGuide(report);
  if (
    report.repo !== 'microsoft/TypeScript' ||
    report.commit.sha !== '5f6db9c9148635b4cbf72f1193b821b9c6b42dcc'
  )
    return null;

  const steps = compilerSteps.map(({ id, prefix, source, label, detail }) => {
    const matches = report.sections?.behavior_traces?.claims?.filter((c) =>
      c.claim.startsWith(prefix)
    );
    const match = matches?.length === 1 ? matches[0] : undefined;
    return {
      id,
      label,
      detail,
      href: `/unpack/typescript/behavior-traces#${id}`,
      claim:
        match?.kind === 'evidence' && match.sources?.includes(source) ? match.claim : undefined,
    };
  });
  if (!steps.every((step) => step.claim)) return null;
  return {
    heading: 'Inside the TypeScript compiler',
    title: 'TypeScript compiler internals — from tsconfig.json to emit',
    description:
      'Trace a batch compile through the native TypeScript compiler in Go. Follow config discovery, program creation and diagnostics in the source at commit 5f6db9c.',
    steps,
  };
}
