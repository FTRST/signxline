// Starts the server with Docker Compose, and makes what it needs on the first run.
import { execFileSync } from 'node:child_process';
import { generateKeyPairSync, randomBytes } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { address, serverConfig } from './config.mjs';
import { request } from './http.mjs';
import { PORT, ROOT, SECRETS, STATE } from './paths.mjs';

const COMPOSE = ['compose', '-p', 'signxline-e2e', '-f', join(ROOT, 'compose.yaml')];
const SERVER = ['signxline', '--config', '/etc/signxline/config.yaml'];
const API_STATE = join(STATE, 'api.json');

// Runs `docker compose`. Returns its output unless `show` sends it to the terminal.
export function compose(args, { input, show, binary, env } = {}) {
  const output = execFileSync('docker', [...COMPOSE, ...args], {
    input, env: { ...process.env, ...env },
    encoding: binary ? 'buffer' : 'utf8',
    stdio: show ? 'inherit' : ['pipe', 'pipe', 'pipe'],
    maxBuffer: 16 * 1024 * 1024,
  });
  return binary ? output : output?.trim();
}

export function checkPrerequisites() {
  const [major, minor] = process.versions.node.split('.').map(Number);
  if (major < 22 || (major === 22 && minor < 12)) throw new Error('Node 22.12 or later is needed');
  const docker = execFileSync('docker', ['version', '--format', '{{.Server.Version}}'],
    { encoding: 'utf8' }).trim();
  if (Number(docker.split('.')[0]) < 28) throw new Error(`Docker 28 or later is needed: ${docker}`);
  compose(['version']);
}

// Files are only made if missing, so a second run keeps the server's keys.
function makeSecrets() {
  mkdirSync(SECRETS, { recursive: true });
  execFileSync('chmod', ['700', STATE, SECRETS]);
  // Readable by the server's user in the container; the 700 folders guard them here.
  const write = (name, data) => writeFileSync(join(SECRETS, name), data, { mode: 0o444 });
  const has = (name) => existsSync(join(SECRETS, name));

  if (!has('master_key')) {
    const key = compose(['run', '--rm', '-T', 'setup', 'keys', 'generate-master']);
    write('master_key', `${key}\n`);
  }
  for (const name of ['db_password', 'admin_password']) {
    if (!has(name)) write(name, `${randomBytes(24).toString('base64')}\n`);
  }
  const certs = ['ca.crt', 'tls.crt', 'tls.key'];
  if (!certs.every(has)) {
    for (const name of certs) rmSync(join(SECRETS, name), { force: true });
    const tar = compose(['run', '--rm', '-T', 'certificate'], { binary: true });
    execFileSync('tar', ['-xf', '-', '-C', SECRETS], { input: tar });
    execFileSync('chmod', ['444', ...certs.map((name) => join(SECRETS, name))]);
  }
}

async function waitUntilReady() {
  for (let attempt = 0; attempt < 150; attempt += 1) {
    try {
      if ((await request('/readyz')).status === 200) return;
    } catch {
      // Not listening yet.
    }
    await new Promise((resolve) => { setTimeout(resolve, 2000); });
  }
  throw new Error('the server did not become ready: run "node e2e.mjs logs"');
}

export async function startServer(mail, password) {
  mkdirSync(STATE, { recursive: true });
  makeSecrets();
  const config = join(STATE, 'config.yaml');
  writeFileSync(config, `${JSON.stringify(serverConfig(mail, PORT), null, 2)}\n`);
  execFileSync('chmod', ['644', config]);
  // Recreate, so that a changed mail config or password takes effect.
  compose(['up', '-d', '--force-recreate', 'server'],
    { show: true, env: { SIGNXLINE_EMAIL__PASSWORD: password } });
  await waitUntilReady();
}

const psql = (sql) => compose(
  ['exec', '-T', 'postgres', 'psql', '-U', 'signxline', '-d', 'signxline', '-tA', '-F', ' ',
    '-c', sql]);
const signxline = (args, input) =>
  compose(['exec', '-T', 'server', ...SERVER, ...args], { input });

const member = () => psql('select user_id, account_id from membership limit 1').split(' ');

// Creates the account, the sending user and API access, once.
export function register(mail) {
  let [userId, accountId] = member();
  if (!userId) {
    accountId = psql('select id from account limit 1')
      || signxline(['account', 'create', '--name', 'E2E Test']).split('\n').pop();
    signxline(['user', 'create', '--email', address(mail.from), '--name', 'Test Sender',
      '--account', accountId, '--role', 'admin', '--password-stdin'],
    readFileSync(join(SECRETS, 'admin_password'), 'utf8'));
    [userId] = member();
    rmSync(API_STATE, { force: true });
  }
  if (existsSync(API_STATE)) return;

  const { publicKey, privateKey } = generateKeyPairSync('rsa', {
    modulusLength: 2048,
    publicKeyEncoding: { type: 'spki', format: 'pem' },
    privateKeyEncoding: { type: 'pkcs1', format: 'pem' },
  });
  const key = signxline(['integration-key', 'create', '--account', accountId, '--name', 'e2e'])
    .split('\n').pop();
  signxline(['integration-key', 'rsa', 'add', '--key', key, '--pem', '/dev/stdin'], publicKey);
  signxline(['consent', 'grant', '--user', userId, '--key', key,
    '--scope', 'signature', 'impersonation']);
  writeFileSync(API_STATE, JSON.stringify({ key, userId, accountId, privateKey }), { mode: 0o600 });
}

export function apiState() {
  if (!existsSync(API_STATE)) {
    throw new Error('not set up yet: run "node e2e.mjs --config mail.yaml" first');
  }
  return JSON.parse(readFileSync(API_STATE, 'utf8'));
}

export function down() {
  compose(['down', '-v'], { show: true });
  rmSync(STATE, { recursive: true, force: true });
}
