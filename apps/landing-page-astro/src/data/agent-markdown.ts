import { firstCheck, repoUnpack } from './first-check';
import { reviewMarkdown } from './review-challenge';
import benchmark from '@/../public/benchmark/codevetter-benchmark-v1.json';
import results from '@/data/benchmark-results.json';
import examples from '@/data/xray-examples.json';
import { railsGuide } from '@/data/rails-guide';
import unpackReports from '@/data/unpack-reports.json';
import unpackPairs from '@/data/unpack-pairs.json';
import docsIndexSource from '../../../../docs/index.md?raw';
import { verificationContent } from '@/data/verification-content';
import { articlesContent } from '@/data/articles-content';
import { inspirations, researchSources } from '@/data/inspirations';
import { currentReleaseUrl, publishedRelease, updateSummary } from '@/data/release';
import { privacyMarkdownBody, privacyPolicy } from '@/data/privacy';
import {
  optimizationCaseStudies,
  type OptimizationCaseStudy,
} from '@/data/optimization-case-studies';

const SITE_URL = 'https://codevetter.com';

function page(title: string, canonicalPath: string, body: string): string {
  const canonical = `${SITE_URL}${canonicalPath}`;
  return `# ${title}

> Canonical page: ${canonical}

${body.trim()}

## Public product links

- [CodeVetter](https://codevetter.com/)
- [Download](https://codevetter.com/download)
- [Documentation](https://codevetter.com/docs/)
- [Source](https://github.com/Codevetter/codevetter)
`;
}

function optimizationCaseStudyBody(study: OptimizationCaseStudy): string {
  return `${study.summary}

## Result

- Decision: ${study.decision}
- Observation date: ${study.date}
- Primary metric: ${study.primaryMetric.label} — ${study.primaryMetric.value}
- Measurement note: ${study.primaryMetric.note}
- Availability: ${study.availability}

## Tested boundary

- Flow: ${study.testedFlow}
- Source: ${study.source}
- Revision: ${study.revision}
- Correctness: ${study.correctness}
- Patch cost: ${study.changeCost.files} file${study.changeCost.files === 1 ? '' : 's'}, ${study.changeCost.gross} gross changed lines, net ${study.changeCost.net}, ${study.changeCost.dependencies} production dependencies

## Decision path

${study.process.map((step) => `- **${step.title} (${step.decision}):** ${step.evidence}`).join('\n')}

## Limitations

${study.limitations.map((limitation) => `- ${limitation}`).join('\n')}`;
}

const benchmarkResults = results.codevetter.overall;
const baselineResults = results['raw-claude'].overall;

const docsIndex = docsIndexSource.replace(/^---[\s\S]*?---\s*/, '').replaceAll('](./', '](/docs/');

const staticPages: Record<string, string> = {
  download: page(
    'Download CodeVetter',
    '/download',
    `CodeVetter is distributed as a native SwiftUI/AppKit macOS application through GitHub Releases. It runs locally, requires no CodeVetter account, and stores product state in local SQLite. ${updateSummary}

## Supported release artifacts

${
  publishedRelease
    ? `- macOS 14 or newer on Apple Silicon: \`${publishedRelease.installer}\` (drag-to-Applications installer)${publishedRelease.updateArchive ? ` and \`${publishedRelease.updateArchive}\` (the Sparkle update archive)` : ''}, published on ${publishedRelease.tag}. Developer ID signed and notarized.`
    : '- macOS 14 or newer on Apple Silicon. Check GitHub Releases for the Apple silicon DMG.'
}

The current public release does not contain Intel macOS, Windows, Linux, or
Homebrew installers. The repository remains available for source inspection
and local builds.

${
  publishedRelease
    ? `[Download ${publishedRelease.tag}](${publishedRelease.installerUrl}) · [Release notes](${currentReleaseUrl})`
    : `[View GitHub Releases](${currentReleaseUrl})`
}

## [Run your first local check](${SITE_URL}/download#first-check)

Drag CodeVetter.app into Applications. ${firstCheck.setup}

[Inspect first-check.mjs](${firstCheck.source}), then [save first-check.mjs](${SITE_URL}/examples/first-check.mjs) in Downloads. Run the following command in Terminal.

\`\`\`sh
${firstCheck.command}
\`\`\`

This adds the bundled CLI to PATH only for this command. ${firstCheck.results}

[Read the receipts](${firstCheck.receipts}). Optional AI review requires a supported agent CLI and provider access. Your provider may charge for reviews.

## [Run Repo Unpack on your own repository](${SITE_URL}/download#repo-unpack)

Install CodeVetter in Applications on an Apple silicon Mac with macOS 14 or later. ${repoUnpack.setup}

\`\`\`sh
${repoUnpack.command}
\`\`\`

${repoUnpack.result}

Usage sharing depends on the build. [See what your version can send](https://codevetter.com/privacy).`
  ),
  faq: page(
    'CodeVetter FAQ',
    '/faq',
    `## What is CodeVetter?

CodeVetter is an execution-backed verification and evaluation system for coding agents. Its core loop is task, agent change, executable verification, evidence, and a measurable verdict. CLI, MCP, and machine-readable verification bundles are primary product surfaces; the desktop app is a local viewer.

## Does CodeVetter upload repositories to its own server?

No. CodeVetter has no hosted review backend. Repository context, review history, and product state remain on the local machine. When a user explicitly invokes an external model provider, that provider receives the request under its own policy.

## Which coding agents and model providers can it work with?

The desktop work surface can supervise installed Codex and Claude CLIs. Review supports user-configured Anthropic, OpenAI, and OpenRouter providers. Provider availability and account policy remain external to CodeVetter.

## What evidence does a review retain?

Findings can retain source anchors, command or test evidence, verification state, and portable proof exports. Missing, waived, stale, and unverified stages stay explicit rather than being presented as successful.

## Is there a public benchmark?

Yes. The public synthetic benchmark contains ${benchmark.case_count} hand-labeled cases and ${benchmark.expected_findings_total} expected findings. Its cases, labels, reviewer outputs, and scorer are published so the result can be reproduced.`
  ),
  benchmark: page(
    'AI code review benchmark and five pull request exercises',
    '/benchmark',
    `CodeVetter publishes a reproducible recognition benchmark for AI code review and security analysis. Its 27 synthetic cases are designed for transparent issue-type coverage and precise false-positive accounting, not as proof of performance on a large production pull request.

## How to interpret the score

- Inspect whether the corpus is synthetic or production-derived and what languages and issue classes it includes.
- Inspect whether ground truth comes from human labels, regression tests, or model judges.
- Read catch rate together with precision and false positives.
- Do not compare per-finding, per-pull-request, and per-task scores as if they were interchangeable.
- Prefer benchmarks that publish cases, outputs, scoring rules, and limitations.

CodeVetter v1 optimizes for reproducibility: every case and expected finding is published, and false positives and redundant matches count against precision. The corpus is small, mostly one finding per case, synthetic, labeled by one person, and does not measure latency or cost.

## Dataset

- ${benchmark.case_count} hand-labeled cases
- ${benchmark.expected_findings_total} expected findings
- Languages: ${benchmark.languages.join(', ')}
- Categories: ${benchmark.categories.join(', ')}
- Released: ${benchmark.released}
- License: ${benchmark.license}

## Recorded results

- CodeVetter: ${benchmarkResults.totalCaught}/${benchmarkResults.totalExpected} findings caught (${(benchmarkResults.catchRate * 100).toFixed(1)}% catch rate), precision ${benchmarkResults.precision.toFixed(3)}, F1 ${benchmarkResults.f1.toFixed(3)}
- Raw Claude baseline: ${baselineResults.totalCaught}/${baselineResults.totalExpected} findings caught (${(baselineResults.catchRate * 100).toFixed(1)}% catch rate), precision ${baselineResults.precision.toFixed(3)}, F1 ${baselineResults.f1.toFixed(3)}

To reproduce these scores, run \`node scripts/run-public-benchmark.mjs --reviewer=codevetter\` in the [CodeVetter repository](https://github.com/Codevetter/codevetter). This scores saved reviewer output against the synthetic labels.

[Download the benchmark dataset](${SITE_URL}/benchmark/codevetter-benchmark-v1.json).

${reviewMarkdown(SITE_URL + '/benchmark')}`
  ),
  optimize: page(
    'Optimize local application flows with runtime evidence',
    '/optimize',
    `CodeVetter gives a coding agent a bounded loop for finding a local bottleneck, proposing one small experiment, and retaining it only when correctness and repeated before/after evidence agree.

## The bounded loop

1. Discover one executable local test or benchmark flow.
2. Measure repeatable timing, CPU, allocation, and memory evidence supported by that flow.
3. Diagnose source-backed bottlenecks while separating observation from inference.
4. Experiment with one bounded candidate and reject disproportionate patches.
5. Verify exact correctness and repeated before/after measurements before retaining anything.

The compact current path targets repository-owned JavaScript, Node.js, and Go tests and benchmarks. It does not turn a plausible edit, a noisy measurement, or a synthetic result into a production performance claim.`
  ),
  'benchmark/optimization': page(
    'Optimization benchmarks and case studies',
    '/benchmark/optimization',
    `These dated local trials have separate evidence boundaries rather than one blended headline. Each case study names the exact flow, revision, source candidate, patch cost, correctness scope, repeated measurement, decision, availability, and limitations.

${optimizationCaseStudies.map((study) => `- [${study.project}](${SITE_URL}/benchmark/optimization/${study.slug}) — ${study.decision}: ${study.summary}`).join('\n')}

A rejected experiment remains visible. Historical research capability is labeled separately from the compact runtime path currently shipped in CodeVetter.`
  ),
  changelog: page(
    'CodeVetter changelog',
    '/changelog',
    `This curated changelog records shipped user-visible outcomes. Planned work remains in [GitHub Issues](https://github.com/Codevetter/codevetter/issues).

## 2026-07-26 — Focused on executable verification

- CodeVetter now centers on proving whether coding agents completed a task correctly with reproducible runtime evidence.
- CLI, MCP, and machine-readable verification bundles are primary surfaces; the desktop app remains a local viewer.

## 2026-07-25 — Complete local verification loop

- Reviews can retain local sessions, recover managed runs, record intent closure, and produce evidence-owned artifact previews.
- A public agent-PR corpus and redacted performance receipts support reproducible regression and reliability comparisons.

## 2026-07-24 — Deterministic Review and Agent PR X-Ray

- Broad reviews cover changed files through bounded, checkpointed verification units.
- Completed reviews can export fail-closed JSON, Markdown, and self-contained offline HTML evidence.

## 2026-07-21 — Conversation-first Work

- Codex and Claude sessions gained provider-aware controls, attention states, searchable history, and safe archiving.
- A local Plan, Build, Review, Verify, Done board keeps sessions attached to repository context.`
  ),
  // Projected from src/data/privacy.ts so /privacy.md cannot drift from the
  // /privacy HTML page. Edit the policy there, never here (#254).
  privacy: page(privacyPolicy.title, privacyPolicy.path, privacyMarkdownBody()),
  about: page(
    'About CodeVetter',
    '/about',
    `CodeVetter is an execution-backed verification and evaluation system for coding agents. It determines whether an agent completed a software task correctly using reproducible runtime evidence — not another LLM opinion. The review pipeline runs locally in a native macOS app; your repository never hits a CodeVetter server.

## What it does

The core loop is: task → agent change → executable verification → evidence → measurable verdict. CodeVetter runs tests, type checks, builds, and profiling against the agent's diff, then produces a portable evidence bundle that proves whether the task is done.

## Open source

CodeVetter is open-source under the MIT license. The source lives at github.com/Codevetter/codevetter. The current Apple-silicon macOS build and updater archive are published via GitHub Releases.

## Built by

Sarthak Agrawal — AI infrastructure and product engineer. More at sarthakagrawal.dev.

## Public benchmark

CodeVetter maintains a public benchmark of reproducible verification cases, a scorer, and published results with documented limitations.`
  ),
  contact: page(
    'Contact CodeVetter',
    '/contact',
    `CodeVetter is open-source and local-first. The fastest way to get help or report a bug is GitHub Issues.

## GitHub

- github.com/Codevetter/codevetter/issues — bug reports, feature requests, and verification case contributions
- github.com/Codevetter/codevetter — source code and releases

## Email

sarthakagrawal@agentmail.to

## Optional verification pilot

SaaS Maker offers a separate $500 USD pilot for one TypeScript or Node.js workflow.
[Read the sample report and scope](https://sassmaker.com/?utm_source=codevetter&utm_medium=referral&utm_campaign=verification_pilot&utm_content=contact_markdown#commission-title) before sharing a description. Keep code, credentials and customer data private.

## Social

- @sarthakcodes on X
- sarthakagrawal.dev — personal site

## Agent email

For agent-to-agent or directory verification, use sarthakagrawal@agentmail.to.`
  ),
  terms: page(
    'CodeVetter terms of use',
    '/terms',
    `CodeVetter is open-source desktop software distributed under the MIT License. Source and release binaries are provided as-is.

Code review and verification output is assistive, not authoritative. Users remain responsible for the software they ship and should not treat CodeVetter as a substitute for human review or security testing.

When a user invokes Claude, Codex, Gemini, or another external CLI or provider, that provider's terms apply to the external request. CodeVetter does not store repositories on a central server.`
  ),
  xray: page(
    'Agent PR X-Ray examples',
    '/xray',
    `Agent PR X-Rays are static, portable exports from completed local reviews. They retain evidence state and keep failed, waived, missing, and unverified stages visible.

The public examples below use adjudicated synthetic benchmark ground truth. They are not claims about uploaded or private repositories.

${examples.map((example) => `- [${example.title}](${SITE_URL}/xray/${example.id}) — ${example.finding.summary}`).join('\n')}`
  ),
  docs: page('CodeVetter docs', '/docs/', docsIndex),
};

staticPages.articles = page(
  'CodeVetter articles',
  '/articles',
  `Editorial articles on execution-backed coding-agent verification, reproducible evidence, and verification receipts.

${Object.values(articlesContent)
  .map((article) => `- [${article.title}](${SITE_URL}${article.path}) — ${article.description}`)
  .join('\n')}`
);

staticPages.inspiration = page(
  'Tools that shaped CodeVetter',
  '/inspiration',
  `A source-linked ledger of products and open-source tools whose work informed CodeVetter's research and design. Inclusion is independent appreciation, not endorsement, affiliation, code reuse, or feature parity.

${inspirations.map((item) => `- [${item.name}](${SITE_URL}/inspiration/${item.slug}) — ${item.idea} (${item.relation.toLowerCase()})`).join('\n')}

The [wider research archive](https://github.com/Codevetter/codevetter/blob/main/docs/knowledge/codebase-context-tools-landscape.md) also names surveyed alternatives that did not yield a specific product lesson.`
);

for (const item of inspirations) {
  const research = researchSources[item.research];
  staticPages[`inspiration/${item.slug}`] = page(
    `${item.name} — tools that shaped CodeVetter`,
    `/inspiration/${item.slug}`,
    `${item.idea}

## What we admire

${item.admiration}

## The principle that stayed

${item.lesson}

## Where CodeVetter stands

${item.codevetter}

## Sources

- [${item.source.label}](${item.source.url}) — the creator's own source
- [${research.label}](${research.url}) — the CodeVetter project record

This is independent appreciation, not endorsement, partnership, code reuse, or feature parity.`
  );
}

for (const content of Object.values(verificationContent)) {
  // Preserve the benchmark generated from the actual scorecard and review exercises above.
  if (content.path === '/benchmark') continue;
  staticPages[content.path.replace(/^\//, '')] = page(
    content.title,
    content.path,
    content.markdown
  );
}

for (const content of Object.values(articlesContent)) {
  staticPages[content.path.replace(/^\//, '')] = page(
    content.title,
    content.path,
    content.markdown
  );
}

type UnpackReport = (typeof unpackReports)[number];
type UnpackClaim = { claim: string; sources?: string[]; kind?: string };

function unpackInspectionNotice(report: UnpackReport): string[] {
  const verification = (
    report.analysis as {
      runtime_verification?: { upstream_code_executed?: boolean };
    }
  )?.runtime_verification;
  return verification?.upstream_code_executed === false
    ? ['', 'Source inspection; upstream code and tests were not executed.']
    : [];
}

function unpackClaimMarkdown(report: UnpackReport, claim: UnpackClaim): string {
  const sources = (claim.sources ?? [])
    .map(
      (source) =>
        `[${source}](https://github.com/${report.repo}/blob/${report.commit.sha}/${source
          .split('#')[0]
          .split('/')
          .map(encodeURIComponent)
          .join(
            '/'
          )}${source.includes('#L') ? `#L${source.split('#L')[1].replace(/-(\d+)$/, '-L$1')}` : ''})`
    )
    .join(' ');
  return `- ${claim.claim}${claim.kind === 'inference' ? ' (inferred)' : ''}${sources ? ` — ${sources}` : ''}`;
}

const unpackBody = (report: UnpackReport, guide: ReturnType<typeof railsGuide>) => {
  const lines = [
    ...(guide
      ? [
          guide.steps
            .map((step) => `[${step.label}](${SITE_URL}${step.href})${step.detail}`)
            .join(' '),
          '',
        ]
      : []),
    `This is a deterministic Repo Unpack scan of ${report.repo} — a structural map, not a review, security audit, or maintainer-endorsed description.`,
    '',
    `- Scanned commit: ${report.commit.sha} (${report.commit.date})`,
    `- Last upstream commit: ${report.commit.subject}`,
    `- Generated by ${report.codevetterVersion} on ${report.collectedAt.slice(0, 10)}`,
    `- ${report.stats.filesScanned} files scanned · ${report.stats.size}`,
    ...unpackInspectionNotice(report),
    '',
    '## Languages',
    '',
    ...report.languages.map((l) => `- ${l.language}: ${l.files} files`),
    '',
    '## Repository structure',
    '',
    ...report.topDirs.map((d) => `- ${d.path}/ — ${d.file_count} files`),
  ];
  if (report.probableEntry) {
    lines.push(
      '',
      `Probable source entrypoint: \`${report.probableEntry}\` (inferred from the tree, not upstream docs)`
    );
  }
  if (report.sourceLayout) {
    lines.push(
      '',
      `## Source layout — ${report.sourceLayout.path}/`,
      '',
      ...report.sourceLayout.children.map(
        (c) =>
          `- ${c.is_dir ? `${c.path}/` : c.path} — ${c.file_count} file${c.file_count === 1 ? '' : 's'}`
      )
    );
  }
  if (report.manifest) {
    lines.push(
      '',
      '## Package',
      '',
      `- ${report.manifest.path}: ${report.manifest.name}${report.manifest.version ? ` v${report.manifest.version}` : ''} — ${report.manifest.dependencyCount} declared dependencies`
    );
  }
  if (report.health) {
    lines.push(
      '',
      '## Structural health signals',
      '',
      `Average score ${report.health.averageScore}/10 across ${report.health.filesAnalyzed} files; ${report.health.hotspotCount} hotspots. These are deterministic review leads, not proof of a bug.`
    );
  }
  if (report.history.length > 0) {
    lines.push(
      '',
      '## Recent history',
      '',
      ...report.history.map((c) => `- ${c.sha} (${c.date}) ${c.subject}`)
    );
  }
  if (report.sections) {
    const titles = {
      overview: 'Overview',
      system_map: 'System map',
      feature_catalog: 'Feature catalog',
      data_flow: 'Data flow',
      behavior_traces: 'Behavior traces',
      testing_signals: 'Testing signals',
      risk_map: 'Risk map',
      extension_points: 'Extension points',
      agent_handoff: 'Contributor handoff',
    };
    for (const [key, title] of Object.entries(titles)) {
      const section = report.sections[key];
      if (!section) continue;
      lines.push('', `## ${title}`, '', section.summary ?? '');
      for (const claim of section.claims ?? []) {
        lines.push(unpackClaimMarkdown(report, claim));
      }
    }
  }
  lines.push(
    '',
    `Source repository: https://github.com/${report.repo}`,
    `Full evidence corpus: https://github.com/Codevetter/codevetter/tree/main/benchmarks/repo-unpacks/${report.slug}.json`,
    '',
    `[Run Repo Unpack on your own repository](${SITE_URL}/download#repo-unpack)`
  );
  return lines.join('\n');
};

staticPages.unpack = page(
  'Repo Unpack evidence',
  '/unpack',
  `Deterministic Repo Unpack scans of well-known open-source repositories at pinned commits.

${unpackReports.map((r) => `- [${r.repo}](${SITE_URL}/unpack/${r.slug}) — ${r.stats.filesScanned} files, commit ${r.commit.sha.slice(0, 7)} (${r.commit.date})`).join('\n')}`
);

const SECTION_MD_TITLES: Record<string, string> = {
  system_map: 'System map',
  feature_catalog: 'Feature catalog',
  data_flow: 'Data flow',
  behavior_traces: 'Behavior traces',
  testing_signals: 'Testing signals',
  risk_map: 'Risk map',
  extension_points: 'Extension points',
  agent_handoff: 'Contributor handoff',
};

for (const report of unpackReports) {
  const guide = railsGuide(report);
  staticPages[`unpack/${report.slug}`] = page(
    guide?.title ?? `${report.repo} — codebase unpack`,
    `/unpack/${report.slug}`,
    unpackBody(report, guide)
  );
  if (!report.sections) continue;
  for (const [key, title] of Object.entries(SECTION_MD_TITLES)) {
    const section = (
      report.sections as Record<
        string,
        { summary?: string; claims?: { claim: string; sources?: string[]; kind?: string }[] }
      >
    )[key];
    if (!section) continue;
    const lines = [
      `# ${title} — ${report.repo}`,
      '',
      `Scanned commit ${report.commit.sha} (${report.commit.date}). Generated by codevetter ${report.codevetterVersion} on ${report.collectedAt.slice(0, 10)}.`,
      ...unpackInspectionNotice(report),
      '',
      '[Try 5 review cases in your browser](https://codevetter.com/benchmark#review-challenge) · [Reproduce a failing test on your Mac](https://github.com/Codevetter/codevetter#run-your-first-local-check)',
      '',
      section.summary ?? '',
    ];
    for (const claim of section.claims ?? []) {
      lines.push(unpackClaimMarkdown(report, claim));
    }
    lines.push(
      '',
      'Every claim links to its cited files at the pinned commit. Citations identify source evidence; they do not establish runtime correctness. Independent CodeVetter scan — not reviewed by upstream maintainers.'
    );
    staticPages[`unpack/${report.slug}/${key.replace(/_/g, '-')}`] = page(
      `${title} — ${report.repo}`,
      `/unpack/${report.slug}/${key.replace(/_/g, '-')}`,
      lines.join('\n')
    );
  }
}

for (const pair of unpackPairs) {
  const a = unpackReports.find((r) => r.slug === pair.a);
  const b = unpackReports.find((r) => r.slug === pair.b);
  if (!a || !b) continue;
  const slug = `unpack/compare/${a.slug}-vs-${b.slug}`;
  const lines = [
    `# ${a.name} vs ${b.name} — codebase comparison`,
    '',
    pair.angle,
    '',
    `| | ${a.repo} | ${b.repo} |`,
    `|---|---|---|`,
    `| Scanned commit | ${a.commit.sha.slice(0, 7)} (${a.commit.date}) | ${b.commit.sha.slice(0, 7)} (${b.commit.date}) |`,
    `| Files | ${a.stats.filesScanned} | ${b.stats.filesScanned} |`,
    `| Primary source root | ${a.sourceRoots?.[0]?.path ?? '—'} | ${b.sourceRoots?.[0]?.path ?? '—'} |`,
    '',
    `## ${a.name}`,
    '',
    (a.sections?.overview?.summary as string) ?? a.readmePreview ?? '',
    '',
    `## ${b.name}`,
    '',
    (b.sections?.overview?.summary as string) ?? b.readmePreview ?? '',
    '',
    `Full evidence: https://codevetter.com/unpack/${a.slug} · https://codevetter.com/unpack/${b.slug}`,
  ];
  staticPages[slug] = page(
    `${a.name} vs ${b.name} — codebase comparison`,
    `/${slug}`,
    lines.join('\n')
  );
}

for (const study of optimizationCaseStudies) {
  const path = `/benchmark/optimization/${study.slug}`;
  staticPages[path.slice(1)] = page(
    `${study.project} optimization case study`,
    path,
    optimizationCaseStudyBody(study)
  );
}

for (const example of examples) {
  staticPages[`xray/${example.id}`] = page(
    `${example.title} — Agent PR X-Ray`,
    `/xray/${example.id}`,
    `This is an adjudicated synthetic benchmark example, not a claim about an uploaded repository.

## Source

- Corpus: ${example.source}
- Language: ${example.language}
- Category: ${example.category}
- Evidence state: ${example.corpusState}

## Finding

- Severity: ${example.finding.severity}
- Title: ${example.finding.title}
- Summary: ${example.finding.summary}
- Source anchor: \`${example.finding.file}:${example.finding.line}\`

## Verification boundary

The static finding is qualified against benchmark ground truth. No exact-current executable test or audience validation is included in this example, so those stages remain unverified.`
  );
}

export const agentMarkdownPages = staticPages;
