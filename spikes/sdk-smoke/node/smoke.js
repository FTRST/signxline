// signxline SDK smoke kit, Node client: the JWT grant and userinfo through
// the docusign-esign SDK (MIT), run as a test client against signxline.
// Prints one final line, `SMOKE node PASS` or `SMOKE node FAIL <reason>`.
// It never prints a token or a key.
'use strict';

const fs = require('fs');
const docusign = require('docusign-esign');

const LANG = 'node';
const OAUTH_HOST = 'account-d.docusign.com';
const KEY_FILE = '/state/jwt/jwt.key';

function finish(result, code) {
  console.log(`SMOKE ${LANG} ${result}`);
  process.exit(code);
}

// The HTTP status and the OAuth `error` code of a failed call, or the
// error's code or name; never the response body as a whole.
function describe(e) {
  const status = (e && (e.status || (e.response && e.response.status))) || '-';
  const body = e && e.response && e.response.body;
  let what = body && typeof body === 'object' && typeof body.error === 'string' ? body.error : null;
  if (!what) what = (e && e.code) || (e && e.name) || 'error';
  return `HTTP ${status} ${what}`;
}

function env(name) {
  const value = process.env[name];
  if (!value) finish(`FAIL ${name} is not set`, 1);
  return value;
}

async function main() {
  const clientId = env('SMOKE_CLIENT_ID');
  const userId = env('SMOKE_USER_A_ID');
  const accountId = env('SMOKE_ACCOUNT_ID');
  const key = fs.readFileSync(KEY_FILE);

  const api = new docusign.ApiClient();
  api.setOAuthBasePath(OAUTH_HOST);

  let token;
  try {
    const res = await api.requestJWTUserToken(
      clientId, userId, ['signature', 'impersonation'], key, 3600);
    token = res && res.body && res.body.access_token;
  } catch (e) {
    finish(`FAIL jwt grant: ${describe(e)}`, 1);
  }
  if (!token) finish('FAIL jwt grant: no access_token in the answer', 1);
  console.log('jwt grant: ok (an access token came back; not printed)');

  let info;
  try {
    info = await api.getUserInfo(token);
  } catch (e) {
    finish(`FAIL userinfo: ${describe(e)}`, 1);
  }
  const sub = info && info.sub;
  const accounts = ((info && info.accounts) || []).map((a) => a && (a.accountId || a.account_id));
  if (sub !== userId) finish('FAIL userinfo: sub is not user A', 1);
  if (!accounts.includes(accountId)) finish('FAIL userinfo: the seeded account is not listed', 1);
  console.log(`userinfo: sub is user A; ${accounts.length} account(s), the seeded one among them`);
  finish('PASS', 0);
}

main().catch((e) => finish(`FAIL unexpected ${(e && e.name) || 'error'}`, 1));
