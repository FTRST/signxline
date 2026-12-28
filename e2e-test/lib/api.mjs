// Sends a document, waits for the signature and saves the result, over the REST API.
import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { request } from './http.mjs';
import { signJwt } from './jwt.mjs';
import { fileNames, sendTag } from './names.mjs';
import { SIGNED } from './paths.mjs';
import { ANCHOR } from './pdf.mjs';
import { apiState } from './server.mjs';

async function call(path, options) {
  const reply = await request(path, options);
  if (reply.status >= 300) {
    throw new Error(`${options?.method ?? 'GET'} ${path}: HTTP ${reply.status} ${reply.body}`);
  }
  return reply.body;
}

// A token lasts an hour, and signing may take longer, so each step asks for one.
async function session() {
  const { key, userId, accountId, privateKey } = apiState();
  const now = Math.floor(Date.now() / 1000);
  const assertion = signJwt({
    iss: key, sub: userId, aud: 'localhost', iat: now, exp: now + 3600,
    scope: 'signature impersonation',
  }, privateKey);
  const token = JSON.parse(await call('/oauth/token', {
    method: 'POST',
    headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
    body: new URLSearchParams(
      { grant_type: 'urn:ietf:params:oauth:grant-type:jwt-bearer', assertion }).toString(),
  }));
  const headers = { Authorization: `Bearer ${token.access_token}` };
  const envelopes = `/restapi/v2.1/accounts/${accountId}/envelopes`;
  return {
    get: (path) => call(envelopes + path, { headers }),
    post: (body) => call(envelopes, {
      method: 'POST',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify(body),
    }),
  };
}

export async function send(pdf, name, email) {
  const tag = sendTag(new Date());
  const subject = `Please sign: contract [${tag}]`;
  const api = await session();
  const { envelopeId } = JSON.parse(await api.post({
    emailSubject: subject,
    status: 'sent',
    documents: [{ documentId: '1', name: `contract-${tag}.pdf`, fileExtension: 'pdf',
      documentBase64: pdf.toString('base64') }],
    recipients: { signers: [{
      recipientId: '1', routingOrder: '1', name, email,
      tabs: { signHereTabs: [{ anchorString: ANCHOR }] },
    }] },
  }));
  console.log(`\nSent to ${email}. Envelope ${envelopeId}`);
  console.log(`Open "${subject}" on this machine and sign it.`);
  return envelopeId;
}

export async function download(envelopeId) {
  console.log('Waiting for the signature. Ctrl+C stops waiting; to carry on later:');
  console.log(`  node e2e.mjs download ${envelopeId}`);
  const path = `/${encodeURIComponent(envelopeId)}`;
  let api;
  let envelope;
  for (;;) {
    api = await session();
    envelope = JSON.parse(await api.get(path));
    if (envelope.status === 'completed') break;
    if (['declined', 'voided'].includes(envelope.status)) {
      throw new Error(`the envelope was ${envelope.status}`);
    }
    await new Promise((resolve) => { setTimeout(resolve, 5000); });
  }
  const { signers } = JSON.parse(await api.get(`${path}/recipients`));
  const tag = /\[(\d{4}-\d{6})\]/.exec(envelope.emailSubject)?.[1] ?? envelopeId.slice(0, 8);
  const names = fileNames(signers[0].name, tag);
  mkdirSync(SIGNED, { recursive: true });
  for (const [kind, document] of [['signed', '1'], ['certificate', 'certificate'],
    ['combined', 'combined?certificate=true']]) {
    const file = join(SIGNED, names[kind]);
    writeFileSync(file, await api.get(`${path}/documents/${document}`));
    console.log('saved', file);
  }
}
