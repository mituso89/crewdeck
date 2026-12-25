import { spawnSync } from 'node:child_process';
import { createHash, createPublicKey, verify } from 'node:crypto';
import { readFileSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const tauriCli = path.join(root, 'ui', 'node_modules', '@tauri-apps', 'cli', 'tauri.js');
const manifestPath = 'latest/download/latest.json';
const ed25519Prefix = Buffer.from('302a300506032b6570032100', 'hex');
const prehashed = 'ED';

export function shippedUpdater() {
  const config = path.join(root, 'crates', 'crewdeck-app', 'tauri.conf.json');
  return JSON.parse(readFileSync(config, 'utf8')).plugins.updater;
}

export function updateFiles(version) {
  return [
    { file: `crewdeck_${version}_amd64.AppImage`, targets: ['linux-x86_64-appimage'] },
    { file: `crewdeck_${version}_x64-setup.exe`, targets: ['windows-x86_64-nsis'] },
    {
      file: `crewdeck_${version}_universal.app.tar.gz`,
      targets: ['darwin-aarch64-app', 'darwin-x86_64-app'],
    },
  ];
}

function minisignLines(encoded) {
  return Buffer.from(encoded, 'base64').toString('utf8').split('\n');
}

export function checkSignature({ pubkey, signature, bytes, version }) {
  const key = Buffer.from(minisignLines(pubkey)[1] ?? '', 'base64');
  const [, signed, comment = '', bound = ''] = minisignLines(signature);
  const signedBytes = Buffer.from(signed ?? '', 'base64');
  const trusted = comment.replace(/^trusted comment: /, '');
  if (key.length !== 42 || signedBytes.length !== 74) {
    throw new Error('the key or the signature is not in the expected format');
  }
  if (signedBytes.toString('latin1', 0, 2) !== prehashed) {
    throw new Error('the signature uses an old format');
  }
  if (!signedBytes.subarray(2, 10).equals(key.subarray(2, 10))) {
    throw new Error('the signature was made with another key than the one in tauri.conf.json');
  }
  const publicKey = createPublicKey({
    key: Buffer.concat([ed25519Prefix, key.subarray(10)]),
    format: 'der',
    type: 'spki',
  });
  const fileSignature = signedBytes.subarray(10);
  const digest = createHash('blake2b512').update(bytes).digest();
  if (!verify(null, digest, publicKey, fileSignature)) {
    throw new Error('the signature does not match the file');
  }
  const commentBytes = Buffer.concat([fileSignature, Buffer.from(trusted)]);
  if (!verify(null, commentBytes, publicKey, Buffer.from(bound, 'base64'))) {
    throw new Error('the signed version was changed');
  }
  if (!trusted.split('\t').includes(`version:${version}`)) {
    throw new Error(`the signature is not for version ${version}`);
  }
}

export function signUpdates({ dir, version }) {
  if (!process.env.TAURI_SIGNING_PRIVATE_KEY) {
    throw new Error('TAURI_SIGNING_PRIVATE_KEY is not set');
  }
  for (const { file } of updateFiles(version)) {
    const result = spawnSync(
      process.execPath,
      [tauriCli, 'signer', 'sign', '--app-version', version, path.join(dir, file)],
      { cwd: root, stdio: ['ignore', 'ignore', 'inherit'] },
    );
    if (result.error || result.status !== 0) {
      throw new Error(`could not sign ${file}`);
    }
    console.log(`signed ${file}`);
  }
}

export function writeManifest({ dir, version, updater = shippedUpdater(), date = new Date() }) {
  const releases = updater.endpoints[0].slice(0, -manifestPath.length);
  if (`${releases}${manifestPath}` !== updater.endpoints[0]) {
    throw new Error(`the update address does not end with ${manifestPath}`);
  }
  const platforms = {};
  for (const { file, targets } of updateFiles(version)) {
    const signature = readFileSync(path.join(dir, `${file}.sig`), 'utf8').trim();
    try {
      checkSignature({
        pubkey: updater.pubkey,
        signature,
        bytes: readFileSync(path.join(dir, file)),
        version,
      });
    } catch (error) {
      throw new Error(`${file}: ${error.message}`, { cause: error });
    }
    for (const target of targets) {
      platforms[target] = { signature, url: `${releases}download/v${version}/${file}` };
    }
  }
  const manifest = {
    version,
    notes: `${releases}tag/v${version}`,
    pub_date: date.toISOString(),
    platforms,
  };
  writeFileSync(path.join(dir, 'latest.json'), `${JSON.stringify(manifest, null, 2)}\n`);
  for (const { file } of updateFiles(version)) {
    rmSync(path.join(dir, `${file}.sig`));
  }
  return manifest;
}

const commands = { sign: signUpdates, manifest: writeManifest };

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const [name, dir, version] = process.argv.slice(2);
  const command = commands[name];
  if (!command || !dir || !/^\d+\.\d+\.\d+$/.test(version ?? '')) {
    console.error('usage: node scripts/release-updates.mjs <sign|manifest> <folder> <version>');
    process.exit(2);
  }
  try {
    command({ dir: path.resolve(dir), version });
  } catch (error) {
    console.error(`release-updates: ${error.message}`);
    process.exit(1);
  }
}
