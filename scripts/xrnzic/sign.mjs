// Signs a file the way the app's updater checks it (native/src/update.rs, `verify`): minisign's
// prehashed Ed25519, base64 encoded whole, as `tauri signer` writes it. No dependencies.
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

export const KEY = path.join(os.homedir(), '.config/xrnzic/update.pem');
const b64 = (b) => Buffer.from(b).toString('base64');
const raw = (pub) => pub.export({ format: 'der', type: 'spki' }).subarray(-32);
const keyId = (pub) => crypto.createHash('sha256').update(raw(pub)).digest().subarray(0, 8);

/** Makes the key once. An existing one is never replaced: installed copies trust only that one. */
export function makeKey(file = KEY) {
  const { privateKey } = crypto.generateKeyPairSync('ed25519');
  fs.mkdirSync(path.dirname(file), { recursive: true, mode: 0o700 });
  fs.writeFileSync(file, privateKey.export({ format: 'pem', type: 'pkcs8' }), { mode: 0o600, flag: 'wx' });
}

export function publicKey(file = KEY) {
  const pub = crypto.createPublicKey(fs.readFileSync(file));
  const body = Buffer.concat([Buffer.from('Ed'), keyId(pub), raw(pub)]);
  return b64(`untrusted comment: minisign public key: xrnzic\n${b64(body)}\n`);
}

export function sign(data, name, file = KEY) {
  const key = crypto.createPrivateKey(fs.readFileSync(file));
  const pub = crypto.createPublicKey(key);
  const sig = crypto.sign(null, crypto.createHash('blake2b512').update(data).digest(), key);
  const comment = `timestamp:${Math.floor(Date.now() / 1000)}\tfile:${name}`;
  const whole = crypto.sign(null, Buffer.concat([sig, Buffer.from(comment)]), key);
  const body = Buffer.concat([Buffer.from('ED'), keyId(pub), sig]);
  return b64(`untrusted comment: signature from xrnzic\n${b64(body)}\ntrusted comment: ${comment}\n${b64(whole)}\n`);
}

if (process.argv[1] === import.meta.filename) {
  const [cmd, file] = process.argv.slice(2);
  if (cmd === 'make-key') makeKey();
  else if (cmd === 'public-key') console.log(publicKey());
  else if (cmd === 'sign' && file) console.log(sign(fs.readFileSync(file), path.basename(file)));
  else { console.error('usage: sign.mjs make-key | public-key | sign <file>'); process.exit(2); }
}
