import { spawnSync } from 'node:child_process';
import { chmodSync, copyFileSync, mkdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const cargoEnv = {
  ...process.env,
  CARGO_BUILD_JOBS: process.env.CARGO_BUILD_JOBS || '2',
};

function fail(message) {
  console.error(`build-cli-sidecar: ${message}`);
  process.exit(1);
}

function run(command, args, options = {}) {
  console.log(`$ ${command} ${args.join(' ')}`);
  const result = spawnSync(command, args, {
    cwd: root,
    env: cargoEnv,
    stdio: 'inherit',
    ...options,
  });
  if (result.error) {
    fail(result.error.message);
  }
  if (result.status !== 0) {
    process.exit(result.status ?? 1);
  }
  return result;
}

function hostTarget() {
  const result = spawnSync('rustc', ['--print', 'host-tuple'], {
    cwd: root,
    env: cargoEnv,
    encoding: 'utf8',
  });
  if (result.error || result.status !== 0) {
    fail('could not determine the Rust host target');
  }
  return result.stdout.trim();
}

function selectedTarget() {
  const index = process.argv.indexOf('--target');
  if (index !== -1) {
    const target = process.argv[index + 1];
    if (!target) {
      fail('--target needs a value');
    }
    return target;
  }
  return hostTarget();
}

function binaryName(target) {
  return target.includes('windows') ? 'crewdeck-cli.exe' : 'crewdeck-cli';
}

function highestVersion(left, right) {
  const leftParts = left.split('.').map(Number);
  const rightParts = right.split('.').map(Number);
  if ([...leftParts, ...rightParts].some(Number.isNaN)) {
    fail(`invalid macOS deployment target ${left}`);
  }
  for (let index = 0; index < Math.max(leftParts.length, rightParts.length); index += 1) {
    const leftPart = leftParts[index] || 0;
    const rightPart = rightParts[index] || 0;
    if (leftPart !== rightPart) {
      return leftPart > rightPart ? left : right;
    }
  }
  return left;
}

function configuredMacosDeploymentTarget() {
  const configPath = path.join(root, 'crates', 'crewdeck-app', 'tauri.macos.conf.json');
  let config;
  try {
    config = JSON.parse(readFileSync(configPath, 'utf8'));
  } catch {
    fail('could not parse the macOS Tauri configuration');
  }
  const version = config.bundle?.macOS?.minimumSystemVersion;
  if (typeof version !== 'string' || version.length === 0) {
    fail('the macOS Tauri configuration must declare minimumSystemVersion');
  }
  return version;
}

function macosDeploymentTarget(target) {
  if (!target.endsWith('-apple-darwin')) {
    return undefined;
  }
  const configured = configuredMacosDeploymentTarget();
  if (target.startsWith('aarch64-')) {
    return highestVersion(configured, '11.0');
  }
  return configured;
}

function cargoBuild(target) {
  const env = { ...cargoEnv };
  const deploymentTarget = macosDeploymentTarget(target);
  if (deploymentTarget !== undefined) {
    env.MACOSX_DEPLOYMENT_TARGET = deploymentTarget;
  }
  run('cargo', [
    'build',
    '--locked',
    '--release',
    '--package',
    'crewdeck-cli',
    '--target',
    target,
  ], { env });
}

function cargoTargetDirectory() {
  const result = spawnSync('cargo', ['metadata', '--format-version', '1', '--no-deps', '--locked'], {
    cwd: root,
    env: cargoEnv,
    encoding: 'utf8',
  });
  if (result.error || result.status !== 0) {
    fail('could not determine the Cargo target directory');
  }
  let metadata;
  try {
    metadata = JSON.parse(result.stdout);
  } catch {
    fail('could not parse cargo metadata');
  }
  if (typeof metadata.target_directory !== 'string' || metadata.target_directory.length === 0) {
    fail('cargo metadata did not report a target directory');
  }
  return metadata.target_directory;
}

function builtBinary(target) {
  return path.join(targetDirectory, target, 'release', binaryName(target));
}

function sidecarBinary(target) {
  return path.join(root, 'target', 'release', `crewdeck-cli-${target}${target.includes('windows') ? '.exe' : ''}`);
}

const target = selectedTarget();
if (!/^[A-Za-z0-9_-]+$/.test(target)) {
  fail(`invalid target triple ${target}`);
}

const targetDirectory = cargoTargetDirectory();

mkdirSync(path.join(root, 'target', 'release'), { recursive: true });

if (target === 'universal-apple-darwin') {
  const targets = ['aarch64-apple-darwin', 'x86_64-apple-darwin'];
  for (const archTarget of targets) {
    cargoBuild(archTarget);
  }
  run('lipo', [
    '-create',
    ...targets.map((archTarget) => builtBinary(archTarget)),
    '-output',
    sidecarBinary(target),
  ]);
} else {
  cargoBuild(target);
  copyFileSync(builtBinary(target), sidecarBinary(target));
}

if (!target.includes('windows')) {
  chmodSync(sidecarBinary(target), 0o755);
}

console.log(`prepared ${path.relative(root, sidecarBinary(target))}`);
