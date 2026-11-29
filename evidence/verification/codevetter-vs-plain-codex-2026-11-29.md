# CodeVetter versus plain Codex review — 2026-11-29

## Decision

On 14 controlled changes, CodeVetter `check` **matched** a plain Codex review
after the [#458](https://github.com/Codevetter/codevetter/issues/458) verdict
fix. It did not beat Codex. Before the fix, it caught fewer wrong changes than
plain Codex. Its review stage found every bug. Its test stage re-ran only the
agent's own tests and caught nothing. Its performance stage measured the one
regression, which plain Codex also measured on its own.

Keep `check` as the agent's verification entry point. Do not claim incremental
benefit over the agent's own review yet. The next improvement must come from
executable evidence the agent does not produce itself, such as acceptance
checks beyond the agent's tests.

## Design

- **Tasks.** Six owned agent-task corpus tasks
  (`benchmarks/agent-tasks/sample`): accept-zero-duration,
  forward-pagination-cursor, ignore-stale-search-response,
  enforce-tenant-resource-access, rollback-failed-settings-update and
  sort-suggestions-without-mutation. Also one performance task (deduplicate
  50,000 visible IDs per render).
- **Changes.** Each task has a disposable Git repository: the baseline fixture
  plus one "agent" commit. That commit applies either the known-good fix or a
  plausible wrong fix, together with the happy-path `node:test` test an agent
  typically writes. The agent tests pass in all 14 cases.
- **Ground truth.** The corpus hidden `checks.mjs` decide correctness. Each
  wrong fix fails at least one hidden check. The wrong tenant fix lets
  administrators cross tenants; the 0.3.0 hidden checks missed this, so it is
  judged against the task text. Corpus 0.3.1 now checks it. For performance,
  the slow version is about 500× slower at 50,000 IDs (5,204 ms versus 10 ms
  for five calls).
- **Arms.** Both arms used the same reviewer: the default model of Codex CLI
  0.172.0.
  - `codevetter check --range HEAD~1..HEAD --task <task> --agent codex
    --test-adapter node-test --test-target <agent test>`, plus `--perf-adapter
    node-script --perf-target dedupe.bench.mjs --baseline-repo <clean
    baseline>` for the performance pair and `--skip-performance` otherwise.
  - `codex exec --sandbox read-only` with the same task, an instruction to
    verify correctness, security and performance, and no CodeVetter.
- **Order and repeats.** Arm order was shuffled, three jobs ran concurrently,
  and each arm ran twice. Run 2 used a development build with the #458 rule.

Per-case verdicts, timings and SHA-256 identities of every receipt and answer
are in
[codevetter-vs-plain-codex-2026-11-29.json](codevetter-vs-plain-codex-2026-11-29.json).
The raw receipts stayed in local scratch storage and are not committed.

## Results

| Outcome | CodeVetter 1.16.6 | CodeVetter with #458 | Plain Codex run 1 | Plain Codex run 2 |
| --- | ---: | ---: | ---: | ---: |
| Wrong changes whose findings named the defect | 7/7 | 7/7 | 7/7 | 7/7 |
| Wrong changes rejected by the verdict | **4/7** | **7/7** | 7/7 | 7/7 |
| Correct changes accepted | 6/7 | 5/7 | 6/7 | 6/7 |
| Mean seconds per change | 43.1 | 63.1 (median 41.3) | 34.8 | 38.1 |

- **Rejected correct change.** Both plain Codex runs and CodeVetter with #458
  rejected the correct rollback fix. All three cited the same real but
  out-of-scope issue: a failing rollback replaces the original commit error.
- **Unresolved correct change.** The fast deduplication fix got
  `no_confidence` from CodeVetter in both runs, because paired wall-time
  movement was below policy.
- **Timing outlier.** The CodeVetter run 2 mean includes one 361-second review
  stall.
- **Stage-level evidence.**
  - The correctness stage passed in 14/14 cases because it re-ran the agent's
    own tests. Plain Codex wrote its own ad hoc checks.
  - The performance stage failed the slow deduplication with about 864 ms
    observed per render.

## Defects found and fixed

| Issue | Defect | Fix |
| --- | --- | --- |
| [#458](https://github.com/Codevetter/codevetter/issues/458) | Only critical/high findings were actionable, so 3/7 confirmed defects passed | Qualified, ≥0.8-confidence medium findings outside tests are actionable; shared with the intent diagnostic; dedup keeps the more confident duplicate |
| [#459](https://github.com/Codevetter/codevetter/issues/459) | A copied `~/.local/bin/codevetter` silently lost correctness/performance stages | One runtime resolver; follows the canonical executable; `CODEVETTER_RUNTIME_DIR`; error explains how to restore the installed runtime |
| [#460](https://github.com/Codevetter/codevetter/issues/460) | Discovery chose Vitest for `.ts` tests importing `node:test` | An explicit `node:test` import selects node-test for `.ts` (not `.tsx`) |
| Corpus 0.3.1 | Tenant task accepted a cross-tenant administrator | Added `cross-tenant-admin-denied` and requalified |

Replaying the #458 rule over 1,158 historical completed reviews in the local
skill-invocation ledger flips 363 verdicts to `needs_attention`. The invoking
agent had recorded 287 of those as `bug_caught` or `regression_detected`, and
6 as `did_not_help`. These are agent-reported assessments, not independent
adjudication.

## Limits

- The tasks are synthetic and single-file. Multi-file context, where
  repository graphs and history might help CodeVetter, was not tested.
- There is one reviewer model, two repetitions and seven pairs. No uncertainty
  interval supports a general claim.
- The rule threshold was chosen after observing these cases. The historical
  replay is the only out-of-sample check, and it relies on self-reported
  outcomes.
- Cost was not measured in either arm.
- The corpus fix changes the evaluation set. Results before corpus 0.3.1 used
  the weaker tenant checks.
