import { randomUUID } from 'node:crypto';
import { spawn } from 'node:child_process';
import { constants } from 'node:fs';
import { access, lstat, mkdtemp, open, readdir, realpath, rm, stat } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, isAbsolute, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

import { LIMITS, boundedTimeout, repositoryRelative } from './contracts.mjs';
import { assertPerformanceExecutionPlanCurrent } from './execution-governance.mjs';
import { parseNodeTestSelection } from './node-test-selection.mjs';

// Resolve the same command as execution without loading runner or project modules.
export async function preflightAdapter({ repositoryRoot, adapter, target, name }) {
  try {
    const root = await realpath(resolve(repositoryRoot));
    const scope = await resolveTarget(root, target);
    const resolved = await buildCommand({ root, adapter, scope, name, benchmarkCount: 1 });
    const candidates = isAbsolute(resolved.program)
      ? [resolved.program]
      : (process.env.PATH ?? '')
          .split(process.platform === 'win32' ? ';' : ':')
          .filter(Boolean)
          .map((directory) =>
            join(
              directory,
              process.platform === 'win32' ? `${resolved.program}.exe` : resolved.program
            )
          );
    let available = false;
    for (const candidate of candidates) {
      try {
        const metadata = await stat(candidate);
        if (!metadata.isFile()) continue;
        await access(candidate, process.platform === 'win32' ? 0 : 1);
        available = true;
        break;
      } catch {
        /* Try the next configured executable location. */
      }
    }
    if (!available) throw new Error('required executable is unavailable');
    return {
      schema_version: 'runtime-prerequisite-preflight/v1',
      status: 'ready',
      limitation: null,
    };
  } catch {
    return {
      schema_version: 'runtime-prerequisite-preflight/v1',
      status: 'unavailable',
      limitation: `Executable prerequisites are unavailable for ${adapter}.`,
    };
  }
}

export async function runClosedAdapter({
  repositoryRoot,
  adapter,
  target,
  name,
  timeoutMs,
  profileDirectory,
  flowDirectory,
  coverageDirectory,
  benchmarkCount = 1,
  vitestReporter,
  executionPlan = null,
}) {
  const root = await realpath(resolve(repositoryRoot));
  const scope = await resolveTarget(root, target);
  const timeout = boundedTimeout(timeoutMs);
  let command;
  try {
    command = await buildCommand({
      root,
      adapter,
      scope,
      name,
      profileDirectory,
      coverageDirectory,
      benchmarkCount,
      vitestReporter,
    });
  } catch (error) {
    return {
      status: 'operational_failure',
      exitCode: null,
      signal: null,
      durationMs: 0,
      stdout: '',
      stderr: '',
      stdoutBytes: 0,
      stderrBytes: 0,
      truncated: false,
      operationalError: error.message,
      scope: { target: scope.relative, name: name ?? null },
      command: {
        executable_identity: `${adapter}:unavailable`,
        arguments: [],
        working_directory: '.',
      },
      environmentValues: [],
    };
  }
  if (
    executionPlan?.decision?.status !== undefined &&
    executionPlan.decision.status !== 'admitted'
  ) {
    throw new Error('performance execution plan is not admitted');
  }
  if (executionPlan) {
    await assertPerformanceExecutionPlanCurrent({
      plan: executionPlan,
      repositoryRoot: root,
      adapter,
      target: scope.relative,
      name: name ?? null,
    });
  }
  const zeroEgress = executionPlan !== null;
  const coverageContext =
    coverageDirectory && adapter === 'node-test' && executionPlan?.plan_id
      ? { nonce: randomUUID(), run_id: executionPlan.plan_id }
      : null;
  const environment = minimalEnvironment({
    coverageContext,
    nodeTestScope: adapter === 'node-test' ? { target: scope.relative, name: name ?? null } : null,
    profileDirectory:
      profileDirectory && ['node-test', 'node-script', 'vitest'].includes(adapter)
        ? profileDirectory
        : null,
    flowDirectory:
      flowDirectory && ['node-test', 'vitest'].includes(adapter) ? flowDirectory : null,
    coverageDirectory: coverageDirectory && adapter === 'node-test' ? coverageDirectory : null,
    zeroEgress:
      zeroEgress && ['node-test', 'node-script', 'vitest', 'playwright'].includes(adapter),
  });
  const execution = await executeAdapterCommand(command, executionPlan, environment, timeout);
  return {
    ...execution,
    coverageContext,
    nodeTestSelection:
      adapter === 'node-test' && !execution.truncated
        ? parseNodeTestSelection(execution.stdout, { target: scope.relative, name })
        : null,
    scope: { target: scope.relative, name: name ?? null },
    command: {
      executable_identity: command.executableIdentity,
      arguments: command.publicArguments,
      working_directory: command.workingDirectory,
    },
    environmentValues: Object.values(environment),
  };
}

function executeAdapterCommand(command, executionPlan, environment, timeoutMs) {
  const ownedCommand = governedCommand(command, executionPlan);
  const launch = (args) =>
    runOwnedProcess({
      program: ownedCommand.program,
      args,
      cwd: command.cwd,
      environment,
      timeoutMs,
    });
  return command.captureVitestJson
    ? runVitestJson(launch, ownedCommand.args)
    : launch(ownedCommand.args);
}

async function runVitestJson(launch, args) {
  // Newer Vitest versions default to a report inside the repository.
  const temporaryDirectory = await mkdtemp(join(tmpdir(), 'codevetter-vitest-'));
  const reportPath = join(temporaryDirectory, 'output.json');
  try {
    const execution = await launch([...args, `--outputFile=${reportPath}`]);
    if (execution.status !== 'exited') return execution;

    const report = await open(
      reportPath,
      constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK
    ).catch((error) => {
      if (error.code === 'ENOENT') return null;
      throw error;
    });
    if (!report) return execution;
    try {
      const metadata = await report.stat();
      if (!metadata.isFile()) throw new Error('Vitest report is not a regular file');
      const buffer = Buffer.alloc(LIMITS.outputBytes + 1);
      const { bytesRead } = await report.read(buffer, 0, buffer.length, 0);
      if (bytesRead === 0) return execution;
      return {
        ...execution,
        stdout: buffer.subarray(0, Math.min(bytesRead, LIMITS.outputBytes)).toString('utf8'),
        stdoutBytes: execution.stdoutBytes + metadata.size,
        truncated: execution.truncated || bytesRead > LIMITS.outputBytes,
      };
    } finally {
      await report.close();
    }
  } finally {
    await rm(temporaryDirectory, { recursive: true, force: true });
  }
}

export async function inspectGoProfile({ profileDirectory, profileName, kind }) {
  if (!['cpu', 'alloc_space'].includes(kind)) throw new Error('unsupported Go profile kind');
  const binary = join(profileDirectory, 'go.test');
  const profile = join(profileDirectory, profileName);
  const args = [
    'tool',
    'pprof',
    '-top',
    '-cum',
    `-nodecount=${LIMITS.hotspots * 8}`,
    '-nodefraction=0',
    '-lines',
    `-unit=${kind === 'cpu' ? 'ms' : 'bytes'}`,
  ];
  if (kind === 'alloc_space') args.push('-alloc_space');
  args.push(binary, profile);
  return runOwnedProcess({
    program: 'go',
    args,
    cwd: profileDirectory,
    environment: minimalEnvironment(),
    timeoutMs: 10_000,
  });
}

async function resolveTarget(root, target) {
  if (typeof target !== 'string' || target.length === 0 || isAbsolute(target)) {
    throw new Error('target must be a non-empty repository-relative file');
  }
  const lexical = resolve(root, target);
  if (repositoryRelative(root, lexical) === null) throw new Error('target escapes repository');
  let metadata;
  let resolved;
  try {
    metadata = await lstat(lexical);
    resolved = await realpath(lexical);
  } catch {
    throw new Error(`target is not a readable regular file: ${target}`);
  }
  if (!metadata.isFile() && !metadata.isSymbolicLink())
    throw new Error('target is not a regular file');
  const contained = repositoryRelative(root, resolved);
  if (contained === null) throw new Error('target symlink escapes repository');
  const resolvedMetadata = await lstat(resolved);
  if (!resolvedMetadata.isFile()) throw new Error('target does not resolve to a regular file');
  return { absolute: resolved, relative: contained };
}

async function buildCommand({
  root,
  adapter,
  scope,
  name,
  profileDirectory,
  coverageDirectory,
  benchmarkCount,
  vitestReporter,
}) {
  const exactPattern = name ? `^${escapeRegExp(name)}$` : null;
  const exactGoPattern = name
    ? name
        .split('/')
        .map((part) => `^${escapeRegExp(part)}$`)
        .join('/')
    : null;
  if (adapter === 'node-test') {
    return nodeTestCommand(root, scope, exactPattern);
  }
  if (adapter === 'node-script') {
    if (!/\.(?:cjs|js|mjs)$/.test(scope.relative)) {
      throw new Error('node-script target must be a JavaScript file');
    }
    const args = [scope.relative];
    return command(root, process.execPath, args, `node:${process.version}`, args);
  }
  if (adapter === 'vitest') {
    return vitestCommand({
      root,
      scope,
      name,
      profileDirectory,
      coverageDirectory,
      vitestReporter,
    });
  }
  if (adapter === 'playwright') {
    const executable = await localExecutable(
      root,
      dirname(scope.absolute),
      'node_modules/@playwright/test/cli.js'
    );
    const runnerArguments = ['test', scope.relative, '--reporter=json'];
    if (name) runnerArguments.push('--grep', escapeRegExp(name));
    const args = [executable, ...runnerArguments];
    return command(root, process.execPath, args, 'local:playwright', runnerArguments);
  }
  if (adapter === 'go-test') {
    if (!scope.relative.endsWith('_test.go'))
      throw new Error('go-test target must end in _test.go');
    const packageDirectory = dirname(scope.absolute);
    const workingDirectory = relative(root, packageDirectory).split(sep).join('/') || '.';
    const args = ['test', '-json'];
    if (exactGoPattern) args.push('-run', exactGoPattern);
    args.push('.');
    return command(packageDirectory, 'go', args, 'path:go', args, workingDirectory);
  }
  if (adapter === 'go-bench') {
    if (!scope.relative.endsWith('_test.go'))
      throw new Error('go-bench target must end in _test.go');
    if (!exactGoPattern) throw new Error('go-bench requires an exact benchmark name');
    const packageDirectory = dirname(scope.absolute);
    const workingDirectory = relative(root, packageDirectory).split(sep).join('/') || '.';
    const args = [
      'test',
      '-run',
      '^$',
      '-bench',
      exactGoPattern,
      '-benchmem',
      '-benchtime=250ms',
      `-count=${benchmarkCount}`,
    ];
    const publicArguments = [...args];
    if (profileDirectory) {
      args.push(
        `-outputdir=${profileDirectory}`,
        '-cpuprofile=go-cpu.pprof',
        '-memprofile=go-mem.pprof',
        '-memprofilerate=1',
        '-o',
        join(profileDirectory, 'go.test')
      );
      publicArguments.push(
        '-outputdir=<owned-temp>',
        '-cpuprofile=go-cpu.pprof',
        '-memprofile=go-mem.pprof',
        '-memprofilerate=1',
        '-o',
        '<owned-temp>/go.test'
      );
    }
    args.push('.');
    publicArguments.push('.');
    return command(packageDirectory, 'go', args, 'path:go', publicArguments, workingDirectory);
  }
  throw new Error(`unsupported adapter: ${adapter}`);
}

async function vitestCommand({
  root,
  scope,
  name,
  profileDirectory,
  coverageDirectory,
  vitestReporter,
}) {
  const executable = await localExecutable(
    root,
    dirname(scope.absolute),
    'node_modules/vitest/vitest.mjs'
  );
  const reporter = vitestReporter ?? (profileDirectory ? 'verbose' : 'json');
  const runnerArguments = ['run', scope.relative, `--reporter=${reporter}`];
  const projectRoot = await nestedVitestRoot(root, dirname(scope.absolute));
  if (projectRoot) runnerArguments.push(`--root=${projectRoot}`);
  if (name) {
    runnerArguments.push('--testNamePattern', `(?:^| )${escapeRegExp(name)}$`);
  }
  const publicArguments = [...runnerArguments];
  if (profileDirectory) {
    runnerArguments.push('--pool=forks', '--maxWorkers=1', '--no-file-parallelism');
    publicArguments.push('--pool=forks', '--maxWorkers=1', '--no-file-parallelism');
  }
  if (coverageDirectory) {
    runnerArguments.push(
      '--coverage.enabled=true',
      '--coverage.provider=v8',
      '--coverage.reporter=json',
      `--coverage.reportsDirectory=${coverageDirectory}`,
      '--coverage.thresholds.lines=0',
      '--coverage.thresholds.functions=0',
      '--coverage.thresholds.statements=0',
      '--coverage.thresholds.branches=0'
    );
    publicArguments.push(
      '--coverage.enabled=true',
      '--coverage.provider=v8',
      '--coverage.reporter=json',
      '--coverage.reportsDirectory=<owned-temp>',
      '--coverage.thresholds.lines=0',
      '--coverage.thresholds.functions=0',
      '--coverage.thresholds.statements=0',
      '--coverage.thresholds.branches=0'
    );
  }
  const nodeArguments = profileDirectory
    ? ['--cpu-prof', `--cpu-prof-dir=${profileDirectory}`]
    : [];
  const args = [...nodeArguments, executable, ...runnerArguments];
  const captureVitestJson = reporter === 'json';
  if (captureVitestJson) publicArguments.push('--outputFile=<owned-temp>');
  return {
    ...command(root, process.execPath, args, 'local:vitest', publicArguments),
    captureVitestJson,
  };
}

function nodeTestCommand(root, scope, exactPattern) {
  const reporter = fileURLToPath(new URL('./node-test-reporter.mjs', import.meta.url));
  const args = ['--test', `--test-reporter=${reporter}`];
  if (exactPattern) args.push(`--test-name-pattern=${exactPattern}`);
  args.push(scope.relative);
  const publicArguments = args.map((arg) =>
    arg.startsWith('--test-reporter=') ? '--test-reporter=codevetter-node-events-and-tap' : arg
  );
  return command(root, process.execPath, args, `node:${process.version}`, publicArguments);
}

function command(cwd, program, args, executableIdentity, publicArguments, workingDirectory = '.') {
  return { program, args, cwd, executableIdentity, publicArguments, workingDirectory };
}

async function nestedVitestRoot(root, directory) {
  const config = /^(?:vite|vitest)\.config\.(?:[cm]?[jt]s)$/;
  const hasConfig = async (candidate) =>
    (await readdir(candidate)).some((file) => config.test(file));
  if (await hasConfig(root)) return null;
  let candidate = directory;
  let projectRoot = repositoryRelative(root, candidate);
  while (projectRoot) {
    if (await hasConfig(candidate)) return projectRoot;
    candidate = dirname(candidate);
    projectRoot = repositoryRelative(root, candidate);
  }
  return null;
}

async function localExecutable(root, startDirectory, relativePath) {
  let directory = startDirectory;
  while (true) {
    const candidate = join(directory, relativePath);
    const conventional = await containedRegularFile(root, candidate);
    if (conventional) return conventional;
    const pnpm = await pnpmExecutable(root, directory, relativePath);
    if (pnpm) return pnpm;
    if (directory === root) break;
    const parent = dirname(directory);
    if (parent === directory || (parent !== root && repositoryRelative(root, parent) === null))
      break;
    directory = parent;
  }
  throw new Error(`required local executable is unavailable: ${relativePath}`);
}

async function pnpmExecutable(root, directory, relativePath) {
  const descriptor =
    relativePath === 'node_modules/vitest/vitest.mjs'
      ? { prefix: 'vitest@', suffix: 'node_modules/vitest/vitest.mjs' }
      : relativePath === 'node_modules/@playwright/test/cli.js'
        ? { prefix: '@playwright+test@', suffix: 'node_modules/@playwright/test/cli.js' }
        : null;
  if (!descriptor) return null;
  const store = join(directory, 'node_modules/.pnpm');
  let entries;
  try {
    entries = await readdir(store);
  } catch {
    return null;
  }
  const matches = entries
    .filter((entry) => entry.startsWith(descriptor.prefix))
    .sort()
    .slice(0, 8);
  for (const entry of matches) {
    const resolved = await containedRegularFile(root, join(store, entry, descriptor.suffix));
    if (resolved) return resolved;
  }
  return null;
}

async function containedRegularFile(root, candidate) {
  try {
    const resolved = await realpath(candidate);
    const metadata = await lstat(resolved);
    return metadata.isFile() && repositoryRelative(root, resolved) !== null ? resolved : null;
  } catch {
    return null;
  }
}

function minimalEnvironment({
  nodeTestScope = null,
  profileDirectory = null,
  flowDirectory = null,
  coverageDirectory = null,
  coverageContext = null,
  zeroEgress = false,
} = {}) {
  const allowed = ['PATH', 'HOME', 'TMPDIR', 'TMP', 'TEMP', 'SYSTEMROOT', 'COMSPEC', 'PATHEXT'];
  const environment = { CI: '1', FORCE_COLOR: '0', NO_COLOR: '1' };
  if (nodeTestScope) environment.CODEVETTER_NODE_TEST_SCOPE = JSON.stringify(nodeTestScope);
  for (const name of allowed) {
    if (typeof process.env[name] === 'string') environment[name] = process.env[name];
  }
  const nodeOptions = [];
  if (profileDirectory) {
    nodeOptions.push('--cpu-prof', `--cpu-prof-dir=${profileDirectory}`);
    const preload = fileURLToPath(new URL('./node-profile-source-preload.mjs', import.meta.url));
    nodeOptions.push(`--import=${pathToFileURL(preload).href}`);
    environment.CODEVETTER_PROFILE_SOURCE_DIRECTORY = profileDirectory;
  }
  if (flowDirectory) {
    const preload = fileURLToPath(new URL('./node-flow-preload.mjs', import.meta.url));
    nodeOptions.push(`--import=${pathToFileURL(preload).href}`);
    environment.CODEVETTER_FLOW_DIRECTORY = flowDirectory;
  }
  if (coverageDirectory) environment.NODE_V8_COVERAGE = coverageDirectory;
  if (coverageDirectory && coverageContext) {
    environment.CODEVETTER_PROFILE_SOURCE_DIRECTORY = coverageDirectory;
    environment.CODEVETTER_COVERAGE_CONTEXT = JSON.stringify(coverageContext);
    const preload = new URL('./node-source-execution-preload.mjs', import.meta.url);
    nodeOptions.push(`--import=${preload.href}`);
  }
  if (zeroEgress) {
    const preload = fileURLToPath(new URL('./node-egress-preload.mjs', import.meta.url));
    nodeOptions.push(`--import=${pathToFileURL(preload).href}`);
    environment.CODEVETTER_NETWORK_POLICY = 'loopback-only';
  }
  if (nodeOptions.length > 0) environment.NODE_OPTIONS = nodeOptions.join(' ');
  return environment;
}

function governedCommand(command, executionPlan) {
  if (!executionPlan || !executionPlan.enforcement?.kind?.startsWith('macos_sandbox')) {
    return { program: command.program, args: command.args };
  }
  const allowLoopback = executionPlan.enforcement.network_scope === 'loopback_only';
  const policy = allowLoopback
    ? '(version 1)(allow default)(deny network*)(allow network-inbound (local ip "*:*"))(allow network-outbound (remote ip "localhost:*"))'
    : '(version 1)(allow default)(deny network*)';
  return {
    program: '/usr/bin/sandbox-exec',
    args: ['-p', policy, command.program, ...command.args],
  };
}

function runOwnedProcess({ program, args, cwd, environment, timeoutMs }) {
  return new Promise((resolvePromise) => {
    const startedAt = Date.now();
    let child;
    try {
      child = spawn(program, args, {
        cwd,
        env: environment,
        shell: false,
        detached: process.platform !== 'win32',
        stdio: ['ignore', 'pipe', 'pipe'],
      });
    } catch (error) {
      resolvePromise(operationalFailure(error, startedAt));
      return;
    }
    const stdout = createBoundedCollector();
    const stderr = createBoundedCollector();
    let timedOut = false;
    let spawnError = null;
    child.stdout.on('data', stdout.push);
    child.stderr.on('data', stderr.push);
    child.once('error', (error) => (spawnError = error));
    const timer = setTimeout(() => {
      timedOut = true;
      terminate(child, 'SIGTERM');
      setTimeout(() => terminate(child, 'SIGKILL'), 500).unref();
    }, timeoutMs);
    timer.unref();
    child.once('close', (code, signal) => {
      clearTimeout(timer);
      resolvePromise({
        status: spawnError ? 'operational_failure' : timedOut ? 'timeout' : 'exited',
        exitCode: code,
        signal: signal ?? null,
        durationMs: Date.now() - startedAt,
        stdout: stdout.value(),
        stderr: stderr.value(),
        stdoutBytes: stdout.totalBytes(),
        stderrBytes: stderr.totalBytes(),
        truncated: stdout.truncated() || stderr.truncated(),
        operationalError: spawnError?.message ?? null,
      });
    });
  });
}

function createBoundedCollector() {
  const chunks = [];
  let retained = 0;
  let total = 0;
  let wasTruncated = false;
  return {
    push(chunk) {
      const value = Buffer.from(chunk);
      total += value.length;
      const remaining = LIMITS.outputBytes - retained;
      if (remaining > 0) {
        const kept = value.subarray(0, remaining);
        chunks.push(kept);
        retained += kept.length;
      }
      if (value.length > remaining) wasTruncated = true;
    },
    value: () => Buffer.concat(chunks).toString('utf8'),
    totalBytes: () => total,
    truncated: () => wasTruncated,
  };
}

function terminate(child, signal) {
  try {
    if (process.platform === 'win32') child.kill(signal);
    else process.kill(-child.pid, signal);
  } catch {
    // The process already exited.
  }
}

function operationalFailure(error, startedAt) {
  return {
    status: 'operational_failure',
    exitCode: null,
    signal: null,
    durationMs: Date.now() - startedAt,
    stdout: '',
    stderr: '',
    stdoutBytes: 0,
    stderrBytes: 0,
    truncated: false,
    operationalError: error.message,
  };
}

function escapeRegExp(value) {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}
