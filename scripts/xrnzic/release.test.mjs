// Runs release.mjs whole against made-up git and gh, with a key made for the test: which build it
// takes, and that the signature names the release, as the app checks (native/src/xrnzic.rs, `signed_as`).
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { makeKey, publicKey } from './sign.mjs';

const root = path.join(import.meta.dirname, '../..');

function release(event) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'release-test-'));
  try {
    const put = (file, text, mode) => {
      fs.mkdirSync(path.dirname(path.join(dir, file)), { recursive: true });
      fs.writeFileSync(path.join(dir, file), text, { mode });
    };
    const key = path.join(dir, '.config/xrnzic/update.pem');
    makeKey(key);
    put('source', `pub const VERSION: &str = "9.9.9";\n"${publicKey(key)}"\n`);
    put('bin/git', `#!/bin/sh\ncase "$*" in rev-parse*) echo 0123456789abcdef;; *xrnzic.rs) cat "${dir}/source";; *Cargo.toml) echo 'version = "1.2.3"';; esac\n`, 0o755);
    // GitHub has one passing build of the commit, started by `event`.
    put('bin/gh', `#!/bin/sh
case "$*" in
  "run list"*"--event push"*) [ ${event} != push ] || echo 77;;
  "run list"*) echo 77;;
  "run download"*) for a in "$@"; do to="$a"; done; echo image > "$to/xrnzic-x86_64.AppImage";;
  "release create"*) echo "$*" > "${dir}/created"; cp "$5" "${dir}/latest.json";;
esac\n`, 0o755);
    fs.mkdirSync(path.join(dir, 'tmp'));
    const ran = spawnSync(process.execPath, [path.join(root, 'scripts/xrnzic/release.mjs')], {
      encoding: 'utf8',
      env: { PATH: `${dir}/bin:${process.env.PATH}`, HOME: dir, TMPDIR: path.join(dir, 'tmp') },
    });
    const read = (f) => (fs.existsSync(path.join(dir, f)) ? fs.readFileSync(path.join(dir, f), 'utf8') : '');
    return { status: ran.status, said: ran.stdout + ran.stderr, created: read('created'), latest: read('latest.json'),
      key: crypto.createPublicKey(fs.readFileSync(key)), left: fs.readdirSync(path.join(dir, 'tmp')) };
  } finally {
    fs.rmSync(dir, { recursive: true });
  }
}

test('the build of a push is signed as its own release', () => {
  const r = release('push');
  assert.equal(r.status, 0, r.said);
  assert.match(r.created, /^release create xrnzic-v9\.9\.9 .*--target 0123456789abcdef/);
  assert.deepEqual(r.left, []);
  const { version, platforms: { 'linux-x86_64-appimage': build } } = JSON.parse(r.latest);
  assert.equal(version, '9.9.9');
  assert.match(build.url, /\/xrnzic-v9\.9\.9\/xrnzic_9\.9\.9_x86_64\.AppImage$/);
  const [, sig, trusted, whole] = Buffer.from(build.signature, 'base64').toString().split('\n');
  assert.ok(trusted.endsWith('\tfile:xrnzic_9.9.9_x86_64.AppImage'), trusted);
  const signature = Buffer.from(sig, 'base64').subarray(10);
  const hash = crypto.createHash('blake2b512').update('image\n').digest();
  assert.ok(crypto.verify(null, hash, r.key, signature));
  const covered = Buffer.concat([signature, Buffer.from(trusted.slice('trusted comment: '.length))]);
  assert.ok(crypto.verify(null, covered, r.key, Buffer.from(whole, 'base64')), 'the name is signed too');
});

test("a pull request's build of the same commit is not what is released", () => {
  const r = release('pull_request');
  assert.equal(r.status, 1);
  assert.match(r.said, /no finished, passing build/);
  assert.equal(r.created, '');
});
