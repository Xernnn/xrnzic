// Publishes xrnzic's current version: takes the AppImage GitHub built from exactly this commit, signs
// it with the key on this computer, and makes the release every installed copy is offered.
//   node scripts/xrnzic/release.mjs [--dry-run]
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { publicKey, sign } from './sign.mjs';

const REPO = 'Xernnn/xrnzic';
const dry = process.argv.includes('--dry-run');
process.chdir(path.join(import.meta.dirname, '../..'));
const run = (cmd, ...args) => execFileSync(cmd, args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] }).trim();
const die = (why) => { console.error(why); process.exit(1); };

run('git', 'fetch', '--quiet', 'origin', 'xrnzic');
const sha = run('git', 'rev-parse', 'origin/xrnzic');
const source = run('git', 'show', `${sha}:native/src/xrnzic.rs`);
const version = source.match(/^pub const VERSION: &str = "(.+)";$/m)?.[1] ?? die('no version found');
if (!source.includes(`"${publicKey()}"`)) die('The key on this computer is not the one the app checks updates with.');
const limusic = run('git', 'show', `${sha}:native/Cargo.toml`).match(/^version = "(.+)"$/m)[1];
const tag = `xrnzic-v${version}`;
if (run('gh', 'release', 'list', '--repo', REPO, '--limit', '200', '--json', 'tagName', '--jq', '.[].tagName').split('\n').includes(tag))
  die(`${tag} is already released. Raise VERSION in native/src/xrnzic.rs first.`);

const id = run('gh', 'run', 'list', '--repo', REPO, '--workflow', 'xrnzic.yml', '--branch', 'xrnzic', '--commit', sha,
  '--event', 'push', '--status', 'success', '--limit', '1', '--json', 'databaseId', '--jq', '.[0].databaseId // ""');
if (!id) die(`GitHub has no finished, passing build of ${sha.slice(0, 8)} yet: gh run list --repo ${REPO}`);

const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'xrnzic-release-'));
try {
  run('gh', 'run', 'download', id, '--repo', REPO, '--name', 'xrnzic-linux', '--dir', dir);
  const name = `xrnzic_${version}_x86_64.AppImage`;
  const image = path.join(dir, name);
  fs.renameSync(path.join(dir, 'xrnzic-x86_64.AppImage'), image);
  const manifest = path.join(dir, 'latest.json');
  fs.writeFileSync(manifest, JSON.stringify({
    version,
    pub_date: new Date().toISOString(),
    platforms: { 'linux-x86_64-appimage': {
      url: `https://github.com/${REPO}/releases/download/${tag}/${name}`,
      signature: sign(fs.readFileSync(image), name),
    } },
  }, null, 2));
  console.log(`xrnzic ${version} on Limusic ${limusic}, commit ${sha.slice(0, 8)}, build ${id}`);
  if (dry) console.log('Dry run: signed, nothing published.');
  else console.log(run('gh', 'release', 'create', tag, image, manifest, '--repo', REPO, '--target', sha, '--latest',
    '--title', `xrnzic ${version}`, '--notes', `Built on Limusic ${limusic}.`));
} finally {
  fs.rmSync(dir, { recursive: true });
}
