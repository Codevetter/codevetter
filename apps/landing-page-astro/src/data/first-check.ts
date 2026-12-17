export const repoUnpack = {
  setup:
    'Open Terminal in the root folder of a Git repository. This scan saves a snapshot on your Mac without running tests or calling an AI model.',
  command:
    '/Applications/CodeVetter.app/Contents/MacOS/codevetter unpack --operation scan --repo . --json',
  result:
    'In the JSON output, look under inventory for files_scanned, languages and entrypoints. Use the suggested entry points to decide which files to read first.',
};

// Keep the example reviewable at the same revision a reader downloads.
export const firstCheck = {
  source:
    'https://github.com/Codevetter/codevetter/blob/f9385e88ec070691d06706a885d642558034fe55/examples/first-check.mjs',
  receipts: 'https://github.com/Codevetter/codevetter#run-your-first-local-check',
  command:
    'PATH="/Applications/CodeVetter.app/Contents/MacOS:$PATH" node "$HOME/Downloads/first-check.mjs"',
  setup:
    'You need Git and Node.js 24 or later for this example. The script creates a temporary Git repository and checks whether a setting keeps an explicit false value. It runs two tests before and after a fix, without an AI provider.',
  results:
    'Expect the first check to fail. Only 1 of 2 tests passes in broken.json (failed). After the fix, both tests pass in fixed.json (passed_with_limits). Terminal prints the folder containing both receipts.',
};
