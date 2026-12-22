// signxline SDK smoke kit, Node client: the JWT grant, userinfo and the
// envelope calls of Plan 1.3 through the docusign-esign SDK (MIT), run as a
// test client against signxline.
// Prints one final line, `SMOKE node PASS` or `SMOKE node FAIL <reason>`.
// It never prints a token or a key.
'use strict';

const fs = require('fs');
const docusign = require('docusign-esign');

const LANG = 'node';
const OAUTH_HOST = 'account-d.docusign.com';
const REST_BASE = 'https://demo.docusign.net/restapi';
const KEY_FILE = '/state/jwt/jwt.key';

function finish(result, code) {
  console.log(`SMOKE ${LANG} ${result}`);
  process.exit(code);
}

// The HTTP status and the error code of a failed call (OAuth `error` or REST
// `errorCode`), or the error's code or name; never the response body as a
// whole.
function describe(e) {
  const status = (e && (e.status || (e.response && e.response.status))) || '-';
  const body = e && e.response && (e.response.body || e.response.data);
  const code = body && typeof body === 'object' ? body.error || body.errorCode : null;
  let what = typeof code === 'string' && /^[A-Za-z_]+$/.test(code) ? code : null;
  if (!what) what = (e && e.code) || (e && e.name) || 'error';
  return `HTTP ${status} ${what}`;
}

function env(name) {
  const value = process.env[name];
  if (!value) finish(`FAIL ${name} is not set`, 1);
  return value;
}

// A one-page PDF with an empty page, with a correct cross-reference table.
function smokePdf() {
  const objects = [
    '<< /Type /Catalog /Pages 2 0 R >>',
    '<< /Type /Pages /Kids [3 0 R] /Count 1 >>',
    '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << >> >>',
  ];
  let pdf = '%PDF-1.4\n';
  let xref = `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n`;
  objects.forEach((object, i) => {
    xref += `${String(pdf.length).padStart(10, '0')} 00000 n \n`;
    pdf += `${i + 1} 0 obj\n${object}\nendobj\n`;
  });
  const start = pdf.length;
  pdf += `${xref}trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${start}\n%%EOF\n`;
  return Buffer.from(pdf, 'latin1');
}

// A failed check of an envelope call; its text is fixed.
class CheckFailed extends Error {}

function check(ok, reason) {
  if (!ok) throw new CheckFailed(reason);
}

// The calls of the Plan 1.3 spec, section 10: a draft with a PDF, sent, read,
// listed, its recipients, documents and custom fields, then to the recycle
// bin and back.
async function envelopeCalls(api, accountId) {
  const envelopes = new docusign.EnvelopesApi(api);
  const folders = new docusign.FoldersApi(api);
  const fromDate = new Date(Date.now() - 3600 * 1000).toISOString();
  const has = (list, id) => ((list && list.envelopes) || []).some((e) => e.envelopeId === id);
  let step = 'create draft';
  try {
    const draft = await envelopes.createEnvelope(accountId, {
      envelopeDefinition: {
        emailSubject: 'SDK smoke',
        status: 'created',
        documents: [{
          documentId: '1',
          name: 'smoke.pdf',
          fileExtension: 'pdf',
          documentBase64: smokePdf().toString('base64'),
        }],
        recipients: {
          signers: [{
            recipientId: '1', routingOrder: '1', name: 'Smoke Signer', email: 'signer@example.test',
          }],
        },
        customFields: { textCustomFields: [{ name: 'smokeRun', value: LANG, show: 'true' }] },
      },
    });
    const id = draft && draft.envelopeId;
    check(id, 'no envelopeId');
    check(draft.status === 'created', 'status is not created');
    console.log('create draft: ok');

    step = 'send';
    const sent = await envelopes.update(accountId, id, { envelope: { status: 'sent' } });
    check(sent.envelopeId === id, 'the answer names another envelope');
    console.log('send: ok');

    step = 'get';
    const read = await envelopes.getEnvelope(accountId, id);
    check(read.envelopeId === id, 'the answer names another envelope');
    check(read.status === 'sent', 'status is not sent');
    console.log('get: ok, status sent');

    step = 'list status changes';
    check(has(await envelopes.listStatusChanges(accountId, { fromDate }), id), 'the envelope is not listed');
    console.log('list status changes from a date: ok');

    step = 'list recipients';
    const signers = (await envelopes.listRecipients(accountId, id)).signers || [];
    check(signers.length === 1 && signers[0].recipientId === '1', 'not the one signer');
    check(signers[0].email === 'signer@example.test', 'not the email sent');
    check(signers[0].status === 'sent', 'the signer is not sent');
    console.log('list recipients: ok');

    step = 'list documents';
    const documents = (await envelopes.listDocuments(accountId, id)).envelopeDocuments || [];
    check(documents.length === 1 && documents[0].documentId === '1', 'not the one document');
    check(documents[0].name === 'smoke.pdf', 'not the name sent');
    console.log('list documents: ok');

    step = 'list custom fields';
    const fields = (await envelopes.listCustomFields(accountId, id)).textCustomFields || [];
    check(fields.length === 1 && fields[0].name === 'smokeRun' && fields[0].value === LANG,
      'not the one field');
    console.log('list custom fields: ok');

    step = 'move to the recycle bin';
    const binned = await folders.moveEnvelopes(accountId, 'recyclebin', { foldersRequest: { envelopeIds: [id] } });
    check(has(binned, id), 'the answer does not name the envelope');
    check(!has(await envelopes.listStatusChanges(accountId, { fromDate }), id), 'the envelope is still listed');
    check(has(await envelopes.listStatusChanges(accountId, { folderIds: 'recyclebin' }), id),
      'the recycle bin does not list the envelope');
    console.log('move to the recycle bin: ok');

    step = 'move back';
    const restored = await folders.moveEnvelopes(accountId, 'sentitems', { foldersRequest: { envelopeIds: [id] } });
    check(has(restored, id), 'the answer does not name the envelope');
    check(has(await envelopes.listStatusChanges(accountId, { fromDate }), id), 'the envelope is not listed again');
    // The bin voids an envelope in process, and a restore leaves it voided (D-0004).
    check((await envelopes.getEnvelope(accountId, id)).status === 'voided', 'status is not voided');
    console.log('move back: ok, voided by the recycle bin (D-0004)');
  } catch (e) {
    finish(`FAIL ${step}: ${e instanceof CheckFailed ? e.message : describe(e)}`, 1);
  }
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

  api.setBasePath(REST_BASE);
  api.addDefaultHeader('Authorization', `Bearer ${token}`);
  await envelopeCalls(api, accountId);
  finish('PASS', 0);
}

main().catch((e) => finish(`FAIL unexpected ${(e && e.name) || 'error'}`, 1));
