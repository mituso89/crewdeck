import { spawnSync } from 'node:child_process';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import { checkPackingTools, repairAppImages } from './repair-appimage.mjs';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const tauriCli = path.join(root, 'ui', 'node_modules', '@tauri-apps', 'cli', 'tauri.js');
const sidecarScript = path.join(root, 'scripts', 'build-cli-sidecar.mjs');
const sidecarConfig = path.join(root, 'crates', 'crewdeck-app', 'tauri.sidecar.conf.json');
const appleSigningVariables = [
  'APPLE_SIGNING_IDENTITY',
  'APPLE_CERTIFICATE',
  'APPLE_CERTIFICATE_PASSWORD',
  'APPLE_ID',
  'APPLE_PASSWORD',
  'APPLE_TEAM_ID',
  'APPLE_API_KEY',
  'APPLE_API_ISSUER',
  'APPLE_API_KEY_PATH',
];
const packagingEnv = { ...process.env };
for (const variable of appleSigningVariables) {
  delete packagingEnv[variable];
}

function fail(message) {
  console.error(`build-bundle: ${message}`);
  process.exit(1);
}

function attempt(step) {
  try {
    step();
  } catch (error) {
    fail(error.message);
  }
}

function run(args) {
  console.log(`$ node ${args.join(' ')}`);
  const result = spawnSync(process.execPath, args, {
    cwd: root,
    env: packagingEnv,
    stdio: 'inherit',
  });
  if (result.error) {
    fail(result.error.message);
  }
  if (result.status !== 0) {
    process.exit(result.status ?? 1);
  }
}

function selectedTarget(args) {
  let target;
  for (let index = 0; index < args.length; index += 1) {
    const arg = args[index];
    if (arg === '--target') {
      if (target !== undefined) {
        fail('--target can only be passed once');
      }
      target = args[index + 1];
      index += 1;
      if (!target) {
        fail('--target needs a value');
      }
    } else if (arg.startsWith('--target=')) {
      if (target !== undefined) {
        fail('--target can only be passed once');
      }
      target = arg.slice('--target='.length);
      if (!target) {
        fail('--target needs a value');
      }
    } else {
      fail(`unsupported argument ${arg}; usage: npm run bundle -- [--target <triple>]`);
    }
  }
  return target;
}

function hostTarget() {
  const result = spawnSync('rustc', ['--print', 'host-tuple'], {
    cwd: root,
    env: packagingEnv,
    encoding: 'utf8',
  });
  if (result.error || result.status !== 0) {
    fail('could not determine the Rust host target');
  }
  return result.stdout.trim();
}

const target = selectedTarget(process.argv.slice(2)) ?? hostTarget();
if (!/^[A-Za-z0-9_-]+$/.test(target)) {
  fail(`invalid target triple ${target}`);
}
const targetArgs = ['--target', target];
const isMacOS = target.endsWith('-apple-darwin');
const isLinux = target.includes('-linux-');
const signingArgs = isMacOS ? [] : ['--no-sign'];

if (isLinux) {
  attempt(checkPackingTools);
}
run([tauriCli, 'build', '--ci', '--no-bundle', ...targetArgs]);
run([sidecarScript, ...targetArgs]);
run([tauriCli, 'bundle', '--ci', ...signingArgs, ...targetArgs, '--config', sidecarConfig]);
if (isLinux) {
  const targetDirectory = path.resolve(root, process.env.CARGO_TARGET_DIR || 'target');
  const appImages = path.join(targetDirectory, target, 'release', 'bundle', 'appimage');
  attempt(() => repairAppImages(appImages));
}
