import corpus from '../../../../benchmarks/agent-prs/public-copilot-corpus.json' with {
  type: 'json',
};

export const challenges = [
  {
    review: '3646349056',
    title: 'A price can be a number or a numeric string.',
    snippet: 'price: { type: ["number", "string"] }',
    question: 'Which input exposes the validation gap?',
    options: ['"3.25"', '"3oops"', '0'],
    answer: 1,
    explanation:
      'The schema accepts any string. The cost parser reads “3oops” as 3. Reject trailing text before calculating the price.',
  },
  {
    review: '3650200676',
    title: 'A Java workflow builds on a self-hosted runner.',
    snippet: 'setup-java → mvn package',
    question: 'Which runner exposes the missing dependency?',
    options: [
      'A clean JDK install without Maven',
      'A JDK with Maven already on PATH',
      'A runner with an empty Maven cache',
    ],
    answer: 0,
    explanation:
      'The setup step supplies a JDK. The build also needs a Maven executable. Test on a clean runner and install Maven explicitly or use a wrapper.',
  },
  {
    review: '3648135740',
    title: 'A refactor should preserve error handling.',
    snippet: 'files, err := os.ReadDir(path)\nif err != nil { return nil, nil }',
    question:
      'The caller tries a fallback log for an empty directory. Which check catches the regression?',
    options: [
      'Read a directory containing two logs',
      'Read an empty directory',
      'Deny directory access with a fallback log available',
    ],
    answer: 2,
    explanation:
      'An unreadable directory looks empty after the refactor. The caller may return a fallback log where the original scan stopped immediately.',
  },
  {
    review: '3649829225',
    title: 'The compiler emits a new default server version.',
    snippet: 'github-mcp-server:v1.6.0 → v1.7.0',
    question: 'The compiler builds. Which check catches stale expected output?',
    options: [
      'Compile the existing Wasm golden fixtures and compare',
      'Parse the new version as a semantic version',
      'Check that the new image exists',
    ],
    answer: 0,
    explanation:
      'Thirteen stored outputs still named v1.6.0. The golden tests compare the generated version literally. Review the changed outputs before accepting them.',
  },
  {
    review: '3648153850',
    title: 'A browser compiler recovers from a panic.',
    snippet: 'compileWorkflow(input) → Promise',
    question:
      'Which regression test would catch a future change that leaves the promise pending after a panic?',
    options: [
      'Compile invalid input and check for a syntax error',
      'Trigger a panic and assert the promise rejects before a deadline',
      'Compile two valid workflows in parallel',
    ],
    answer: 1,
    explanation:
      'The reviewer flagged a missing test. An ordinary error skips the panic handler. Inject a panic and check for the expected rejection within a time limit so a hanging promise fails the test.',
  },
].map((challenge) => {
  const record = corpus.cases.find(
    (item) => item.ground_truth[0].id === 'review-' + challenge.review
  );
  if (!record || record.ground_truth[0].adjudication !== 'confirmed') {
    throw new Error('Missing confirmed review ' + challenge.review);
  }
  return {
    ...challenge,
    questionId: 'question-' + challenge.review,
    answerId: 'answer-' + challenge.review,
    source: record.source.pr_url + '#discussion_r' + challenge.review,
  };
});

export const scoring =
  'Choose one check per case. Each correct choice earns one point. Your score is separate from the 27-case synthetic benchmark.';

export function reviewMarkdown(base: string) {
  const questions = challenges.map((item, index) =>
    [
      '### [' + (index + 1) + '. ' + item.title + '](' + base + '#' + item.questionId + ')',
      '```\n' + item.snippet + '\n```',
      item.question,
      item.options.map((option, i) => '- ' + 'ABC'[i] + '. ' + option).join('\n'),
    ].join('\n\n')
  );
  const answers = challenges.map(
    (item, index) =>
      `${index + 1}. [Answer ${'ABC'[item.answer]}](${base}#${item.answerId}) — ${item.explanation} [Original review](${item.source})`
  );
  return [
    '## [Five review exercises](' + base + '#review-challenge)',
    'Adapted from Copilot pull requests in github/gh-aw. ' + scoring,
    ...questions,
    '### [Answer key and sources](' + base + '#review-key)',
    answers.join('\n'),
  ].join('\n\n');
}
