#!/usr/bin/env node
// Runs the Repo Unpack synthesis layer on a corpus record headlessly:
// builds the same evidence-cited prompt the app uses (see
// build_synthesis_prompt in crates/codevetter-core/src/commands/unpack.rs),
// runs the selected agent inside a local clone and stores the parsed report on
// the corpus record. Requires a clone dir containing the repo at the scanned
// commit.
//
//   node scripts/analyze-unpack-repo.mjs <slug> --clone <path-to-clone>

import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { parseArgs } from 'node:util';
import { gitHeadSha, repoUnpackCorpusPath } from './repo-unpack-corpus.mjs';

const usage =
  'usage: node scripts/analyze-unpack-repo.mjs <slug> --clone <path> [--agent codex|claude|grok] [--emit-prompt <path>]';
let options;
try {
  options = parseArgs({
    allowPositionals: true,
    options: {
      clone: { type: 'string' },
      agent: { type: 'string' },
      'emit-prompt': { type: 'string' },
    },
    tokens: true,
  });
} catch (error) {
  console.error(error.message);
  console.error(usage);
  process.exit(1);
}
const [slug, ...extra] = options.positionals;
const { clone: cloneDir, agent = 'codex', 'emit-prompt': promptPath } = options.values;
if (!slug || !cloneDir || extra.length) {
  console.error(usage);
  process.exit(1);
}
if (
  options.tokens.filter((token) => token.kind === 'option' && token.name === 'agent').length > 1
) {
  console.error('Choose exactly one executor with --agent.');
  process.exit(1);
}
if (!['codex', 'claude', 'grok'].includes(agent)) {
  console.error('Choose a supported executor with --agent codex, claude, or grok.');
  process.exit(1);
}

const corpusPath = repoUnpackCorpusPath(slug);
const record = JSON.parse(readFileSync(corpusPath, 'utf8'));
const inv = record.scan.inventory;

const headSha = gitHeadSha(cloneDir);
if (headSha !== inv.commit_sha) {
  console.error(
    `clone is at ${headSha.slice(0, 7)} but the scan is of ${inv.commit_sha.slice(0, 7)} — refusing to mix commits`
  );
  process.exit(1);
}

const lines = (arr, fmt) => arr.map(fmt).join('\n');
const inventoryContext = [
  `Repo: ${inv.repo_name}`,
  `Commit: ${inv.commit_sha}`,
  `Branch: ${inv.branch ?? 'unknown'}`,
  `Remote: ${inv.remote_url ?? 'unknown'}`,
  `Files scanned: ${inv.files_scanned} (skipped ${inv.files_skipped})`,
  inv.max_files_hit ? '(file walk was capped — large repo)' : null,
  `Stack tags: ${(inv.stack_tags ?? []).join(', ')}`,
  '',
  'Languages (top 10):',
  lines(
    (inv.languages ?? []).slice(0, 10),
    (l) => `  - ${l.language} — ${l.files} files, ${l.bytes} bytes`
  ),
  '',
  'Top-level dirs:',
  lines((inv.top_level_dirs ?? []).slice(0, 20), (d) => `  - ${d.path}/ — ${d.file_count} files`),
  '',
  'Manifests:',
  lines(
    (inv.manifests ?? []).slice(0, 10),
    (m) =>
      `  - ${m.path} (${m.kind})${m.name ? ` name=${m.name}` : ''}${m.version ? ` v${m.version}` : ''}`
  ),
  '',
  'Entrypoints detected:',
  lines((inv.entrypoints ?? []).slice(0, 15), (e) => `  - ${e.path} (${e.reason})`),
  '',
  'Docs:',
  lines((inv.docs ?? []).slice(0, 15), (d) => `  - ${d.path}`),
  '',
  'Config files:',
  (inv.config_files ?? []).slice(0, 15).join(', '),
]
  .filter((x) => x !== null)
  .join('\n');

const prompt = `You are CodeVetter Repo Unpacked. You will produce a deep, evidence-backed system brief
for the repo described below. The inventory I've assembled is only the skeleton — your job is to
INVESTIGATE the repo using your file-read and search tools, then synthesise a rich brief grounded
in what you actually read. Return ONLY valid JSON (no markdown fences, no commentary).

Investigation requirements (do these before writing claims):
- Open and read at least 12 source files. Prioritise: every listed entrypoint, the top 3 manifests, the largest source files in the top dirs, all notable configs, and any docs that describe architecture.
- Walk at least 3 user-visible flows end-to-end (e.g. "startup", "primary action", "persistence path") by reading the relevant files in sequence.
- Inspect tests if present. Note framework, what is covered, what isn't.
- Look for security-sensitive code paths (auth, secrets, IPC, shell-out, network, file IO outside repo root).
- Look for extension points (registries, plugin systems, command tables, routers, factory functions).

Required JSON shape:
{
  "overview": "2-4 sentence elevator pitch grounded in what you actually read — what the system does, who it's for, what's distinctive.",
  "system_map": { "summary": "...", "claims": [{"claim":"...","sources":["src/main.rs"],"kind":"evidence"}] },
  "feature_catalog":   { "summary": "...", "claims": [...] },
  "data_flow":         { "summary": "...", "claims": [...] },
  "behavior_traces":   { "summary": "...", "claims": [...] },
  "testing_signals":   { "summary": "...", "claims": [...] },
  "risk_map":          { "summary": "...", "claims": [...] },
  "extension_points":  { "summary": "...", "claims": [...] },
  "agent_handoff":     { "summary": "...", "claims": [...] },
  "agent_prompt": "Reusable prompt block (300-700 words) future agents can paste in to onboard."
}

Rules:
- Every claim MUST list at least one \`sources\` file path that EXISTS in the repo. Multi-file claims are encouraged — cite 2-4 sources where appropriate.
- You may append \`#Lstart-end\` to a source path to point at a specific line range you read.
- Use kind "evidence" when sources directly support the claim. Use kind "inference" only when reading between the lines; mark such claims clearly and use them sparingly (<20% of claims).
- Do not invent files. If you cannot cite a file, omit the claim.
- Target 8-15 claims per section. Each claim should be concrete and load-bearing — name functions, commands, files, env vars, types. Avoid vague restatements.
- Each section summary should be 3-6 sentences. Do not pad.

Section briefs:
- system_map: entrypoints, modules, runtime boundaries, storage layer, external integrations, build/test commands, deployment shape.
- feature_catalog: every user-facing feature — routes, screens, CLI subcommands, jobs, APIs, provider integrations.
- data_flow: how data moves end-to-end. Input boundaries → transforms → state owners → output boundaries.
- behavior_traces: ordered walk-throughs of important flows (startup, primary action, persistence). Name the functions called in order.
- testing_signals: test frameworks, which dirs hold tests, what's covered vs uncovered, CI integration.
- risk_map: security-sensitive paths, untested critical flows, fragile coupling, dead/legacy code, blast-radius hotspots.
- extension_points: where new code is meant to plug in — registries, command tables, plugin interfaces, route lists, factory functions.
- agent_handoff: conventions, safe edit boundaries, files an agent must read first, tests to run, known traps.
- agent_prompt: a copy-pasteable handoff prompt summarising the project for future agents.

${inventoryContext}`;

if (!existsSync(join(cloneDir, '.git'))) {
  console.error(`${cloneDir} is not a git clone`);
  process.exit(1);
}

if (promptPath !== undefined) {
  writeFileSync(promptPath, prompt, 'utf8');
  console.log(`prompt written to ${promptPath}`);
  process.exit(0);
}

console.log(
  `analyzing ${record.repo} at ${headSha.slice(0, 7)} via ${agent} (this takes minutes)…`
);
const started = Date.now();

let text;
let cost = null;
let modelUsed = `cli:${agent}`;
if (agent === 'grok') {
  // grok headless: strict JSON schema constrains the output shape; read tools
  // only via --allow. Final message lands on stdout.
  const claimSection = {
    type: 'object',
    properties: {
      summary: { type: 'string' },
      claims: {
        type: 'array',
        items: {
          type: 'object',
          properties: {
            claim: { type: 'string' },
            sources: { type: 'array', items: { type: 'string' } },
            kind: { type: 'string', enum: ['evidence', 'inference'] },
          },
          required: ['claim', 'sources', 'kind'],
        },
      },
    },
    required: ['summary', 'claims'],
  };
  const schema = JSON.stringify({
    type: 'object',
    properties: {
      overview: { type: 'string' },
      system_map: claimSection,
      feature_catalog: claimSection,
      data_flow: claimSection,
      behavior_traces: claimSection,
      testing_signals: claimSection,
      risk_map: claimSection,
      extension_points: claimSection,
      agent_handoff: claimSection,
      agent_prompt: { type: 'string' },
    },
    required: [
      'overview',
      'system_map',
      'feature_catalog',
      'data_flow',
      'behavior_traces',
      'testing_signals',
      'risk_map',
      'extension_points',
      'agent_handoff',
      'agent_prompt',
    ],
  });
  let raw;
  try {
    raw = execFileSync(
      '/Users/sarthak/.grok/bin/grok',
      [
        '-p',
        prompt,
        '--output-format',
        'json',
        '--json-schema',
        schema,
        '--allow',
        'Read,Glob,Grep,LS',
      ],
      {
        encoding: 'utf8',
        cwd: cloneDir,
        input: '',
        maxBuffer: 128 * 1024 * 1024,
        timeout: 30 * 60 * 1000,
      }
    );
  } catch (e) {
    // grok exits nonzero on transient "Internal error" but may still have
    // emitted a usable envelope before dying.
    if (e.stdout) {
      const start = e.stdout.indexOf('{');
      if (start >= 0) raw = e.stdout.slice(start);
    }
    if (!raw) throw e;
  }
  const env = JSON.parse(raw);
  if (env.http_status || (env.message && !env.structuredOutput && !env.result)) {
    console.error(`${record.repo}: grok API error — ${env.message ?? env.http_status}`);
    process.exit(1);
  }
  if (env.structuredOutput) {
    // Schema-constrained output is already the report object.
    const report = env.structuredOutput;
    const usage = Object.values(env.modelUsage ?? {})[0];
    if (usage?.canonicalModel) modelUsed = usage.canonicalModel;
    record.report = report;
    record.analysis = {
      agent,
      model: modelUsed,
      runtime_ms: Date.now() - started,
      cost_usd: null,
      collected_at: new Date().toISOString(),
    };
    writeFileSync(corpusPath, `${JSON.stringify(record, null, 2)}\n`, 'utf8');
    console.log(
      `${record.repo}: report written — ${modelUsed}, ${Math.round((Date.now() - started) / 1000)}s`
    );
    process.exit(0);
  }
  text = env.result ?? env.message ?? env.response ?? raw;
} else if (agent === 'codex') {
  // codex exec: JSONL events on stdout; the last agent message is the result.
  // stdin is closed (`input: ''`) so parallel runs don't contend for it.
  let raw;
  try {
    raw = execFileSync('codex', ['exec', '--json', '--sandbox', 'read-only', prompt], {
      encoding: 'utf8',
      cwd: cloneDir,
      input: '',
      maxBuffer: 128 * 1024 * 1024,
      timeout: 30 * 60 * 1000,
    });
  } catch (e) {
    raw = e.stdout;
    if (!raw) throw e;
  }
  const messages = raw
    .split('\n')
    .filter(Boolean)
    .map((l) => {
      try {
        return JSON.parse(l);
      } catch {
        return null;
      }
    })
    .filter(Boolean);
  const last = [...messages].reverse().find((m) => m.item?.text || m.message || m.result);
  text = last?.item?.text ?? last?.message ?? last?.result ?? '';
} else if (agent === 'claude') {
  const raw = execFileSync(
    'claude',
    ['-p', '--output-format', 'json', '--allowedTools', 'Read Glob Grep LS WebSearch WebFetch'],
    {
      encoding: 'utf8',
      cwd: cloneDir,
      input: prompt,
      maxBuffer: 64 * 1024 * 1024,
      timeout: 20 * 60 * 1000,
    }
  );
  const envelope = JSON.parse(raw);
  text = envelope.result ?? '';
  cost = envelope.total_cost_usd ?? null;
  const usage = Object.values(envelope.modelUsage ?? {})[0];
  if (usage?.canonicalModel) modelUsed = usage.canonicalModel;
}
const jsonStart = text.indexOf('{');
const jsonEnd = text.lastIndexOf('}');
if (jsonStart < 0 || jsonEnd <= jsonStart) {
  console.error('no JSON object in agent output; first 400 chars:', text.slice(0, 400));
  process.exit(1);
}
const report = JSON.parse(text.slice(jsonStart, jsonEnd + 1));

record.report = report;
record.analysis = {
  agent,
  model: modelUsed,
  runtime_ms: Date.now() - started,
  cost_usd: cost,
  collected_at: new Date().toISOString(),
};
writeFileSync(corpusPath, `${JSON.stringify(record, null, 2)}\n`, 'utf8');
console.log(
  `${record.repo}: report written — ${cost == null ? 'subscription' : `$${cost.toFixed(2)}`}, ${Math.round((Date.now() - started) / 1000)}s`
);
