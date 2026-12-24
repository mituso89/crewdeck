import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { shippedUpdater, updateFiles, writeManifest } from './release-updates.mjs';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const script = path.join(root, 'scripts', 'release-updates.mjs');
const tauriCli = path.join(root, 'ui', 'node_modules', '@tauri-apps', 'cli', 'tauri.js');
const version = '9.9.9';
const password = 'throwaway-password';
let keys;
let folder;

function throwawayKey(name) {
  const file = path.join(keys, name);
  const made = spawnSync(process.execPath, [
    tauriCli, 'signer', 'generate', '--ci', '-p', password, '-w', file,
  ]);
  assert.equal(made.status, 0);
  return { secret: readFileSync(file, 'utf8'), pubkey: readFileSync(`${file}.pub`, 'utf8') };
}

function sign(key, signedVersion = version) {
  return spawnSync(process.execPath, [script, 'sign', folder, signedVersion], {
    encoding: 'utf8',
    env: {
      ...process.env,
      TAURI_SIGNING_PRIVATE_KEY: key?.secret ?? '',
      TAURI_SIGNING_PRIVATE_KEY_PASSWORD: password,
    },
  });
}

function manifestFor(key) {
  return writeManifest({
    dir: folder,
    version,
    updater: { ...shippedUpdater(), pubkey: key.pubkey },
    date: new Date('2027-01-02T03:04:05Z'),
  });
}

let release;
let other;

before(() => {
  keys = mkdtempSync(path.join(tmpdir(), 'crewdeck-keys-'));
  folder = mkdtempSync(path.join(tmpdir(), 'crewdeck-release-'));
  release = throwawayKey('release');
  other = throwawayKey('other');
  for (const { file } of updateFiles(version)) {
    writeFileSync(path.join(folder, file), `test bytes of ${file}`);
  }
});

after(() => {
  rmSync(keys, { recursive: true });
  rmSync(folder, { recursive: true });
});

test('signs every update file without printing the key, its password or a signature', () => {
  const signed = sign(release);
  assert.equal(signed.status, 0, signed.stderr);
  const files = updateFiles(version).map(({ file }) => file);
  assert.equal(signed.stdout, files.map((file) => `signed ${file}\n`).join(''));
  for (const secret of [release.secret.trim(), password]) {
    assert.ok(!`${signed.stdout}${signed.stderr}`.includes(secret));
  }
});

test('writes latest.json with this repository\'s download addresses and removes the .sig files', () => {
  assert.equal(sign(release).status, 0);
  manifestFor(release);
  const manifest = JSON.parse(readFileSync(path.join(folder, 'latest.json'), 'utf8'));
  const base = 'https://github.com/mituso89/crewdeck/releases';
  assert.equal(manifest.version, version);
  assert.equal(manifest.notes, `${base}/tag/v9.9.9`);
  assert.equal(manifest.pub_date, '2027-01-02T03:04:05.000Z');
  assert.deepEqual(
    Object.fromEntries(Object.entries(manifest.platforms).map(([name, { url }]) => [name, url])),
    {
      'linux-x86_64-appimage': `${base}/download/v9.9.9/crewdeck_9.9.9_amd64.AppImage`,
      'windows-x86_64-nsis': `${base}/download/v9.9.9/crewdeck_9.9.9_x64-setup.exe`,
      'darwin-aarch64-app': `${base}/download/v9.9.9/crewdeck_9.9.9_universal.app.tar.gz`,
      'darwin-x86_64-app': `${base}/download/v9.9.9/crewdeck_9.9.9_universal.app.tar.gz`,
    },
  );
  assert.deepEqual(readdirSync(folder).filter((file) => file.endsWith('.sig')), []);
});

test('refuses signatures from another key', () => {
  assert.equal(sign(other).status, 0);
  assert.throws(() => manifestFor(release), /made with another key/);
});

test('refuses signatures for another version', () => {
  assert.equal(sign(release).status, 0);
  const [{ file }] = updateFiles(version);
  const signed = spawnSync(process.execPath, [
    tauriCli, 'signer', 'sign', '-k', release.secret, '-p', password,
    '--app-version', '9.9.8', path.join(folder, file),
  ]);
  assert.equal(signed.status, 0);
  assert.throws(() => manifestFor(release), /not for version 9\.9\.9/);
});

test('refuses a file that changed after signing', () => {
  assert.equal(sign(release).status, 0);
  const file = path.join(folder, updateFiles(version)[0].file);
  const bytes = readFileSync(file);
  writeFileSync(file, 'changed');
  assert.throws(() => manifestFor(release), /does not match the file/);
  writeFileSync(file, bytes);
});

test('refuses to sign without a key', () => {
  const signed = sign(null);
  assert.equal(signed.status, 1);
  assert.match(signed.stderr, /TAURI_SIGNING_PRIVATE_KEY is not set/);
});

test('hands the signing secrets to one step of the sign job only', () => {
  const workflow = readFileSync(path.join(root, '.github', 'workflows', 'bundles.yml'), 'utf8');
  const jobs = workflow.slice(workflow.indexOf('\njobs:\n')).split(/\n(?= {2}[a-z]+:\n)/);
  const signJob = jobs.find((job) => job.startsWith('  sign:\n'));
  const steps = signJob.split(/\n(?= {6}- )/);
  const using = steps.filter((step) => step.includes('secrets.'));
  assert.equal(using.length, 1);
  assert.match(using[0], /run: node scripts\/release-updates\.mjs sign /);
  assert.equal(workflow.split('secrets.').length, using[0].split('secrets.').length);
  assert.match(signJob, /github\.repository == 'mituso89\/crewdeck'/);
  assert.doesNotMatch(workflow, /pull_request/);
});
