import assert from 'node:assert/strict';
import { generateKeyPairSync, verify } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { signJwt } from '../lib/jwt.mjs';
import { address, parseMailConfig, serverConfig } from '../lib/config.mjs';
import { fileNames, sendTag } from '../lib/names.mjs';
import { ANCHOR, textToPdf } from '../lib/pdf.mjs';

const MAIL = 'host: smtp.gmail.com\nuser: a@example.com\nfrom: a@example.com\ntls: starttls\n';

test('reads the mail config, with comments and quotes', () => {
  assert.deepEqual(parseMailConfig(`# mine\n${MAIL}port: "587" # submission\n`), {
    host: 'smtp.gmail.com', user: 'a@example.com', from: 'a@example.com', tls: 'starttls',
    port: 587,
  });
});

test('refuses a password, unknown keys and missing keys', () => {
  assert.throws(() => parseMailConfig(`${MAIL}password: x\n`), /password/);
  assert.throws(() => parseMailConfig(`${MAIL}colour: red\n`), /colour/);
  assert.throws(() => parseMailConfig('host: h\nuser: u\n'), /from/);
  assert.throws(() => parseMailConfig(`${MAIL}port: many\n`), /port/);
});

test('takes the address out of a sender with a name', () => {
  assert.equal(address('signxline <sign@example.com>'), 'sign@example.com');
  assert.equal(address('sign@example.com'), 'sign@example.com');
});

test('server config sends by SMTP and holds no password', () => {
  const config = serverConfig(parseMailConfig(MAIL), 8443);
  assert.equal(config.email.driver, 'smtp');
  assert.equal(config.email.password, undefined);
  assert.equal(config.signing.url, 'https://localhost:8443');
});

test('names files after the signer and the send', () => {
  const tag = sendTag(new Date(2026, 11, 27, 19, 30, 15));
  assert.equal(tag, '1227-193015');
  assert.equal(fileNames('Jane Doe', tag).signed, 'jane-doe_1227-193015_signed.pdf');
  assert.equal(fileNames('../..', tag).combined, 'signer_1227-193015_combined.pdf');
});

test('makes a PDF with a correct cross-reference offset', () => {
  const pdf = textToPdf('Hi (there)\n').toString('latin1');
  assert.ok(pdf.startsWith('%PDF-1.4'));
  assert.ok(pdf.includes('(Hi \\(there\\)) Tj'));
  const start = Number(/startxref\n(\d+)/.exec(pdf)[1]);
  assert.equal(pdf.slice(start, start + 4), 'xref');
});

test('refuses lines and characters it cannot draw', () => {
  assert.throws(() => textToPdf('x'.repeat(81)), /line 1/);
  assert.throws(() => textToPdf('ok\n\u201cquoted\u201d'), /line 2/);
});

test('the sample contract has a signature line and converts', () => {
  const text = readFileSync(new URL('../contract.txt', import.meta.url), 'utf8');
  assert.ok(text.includes(ANCHOR));
  assert.ok(textToPdf(text).length > 0);
});

test('signs a token the public key verifies', () => {
  const { publicKey, privateKey } = generateKeyPairSync('rsa', { modulusLength: 2048 });
  const [head, claims, signature] = signJwt({ aud: 'localhost' }, privateKey).split('.');
  assert.ok(verify('RSA-SHA256', Buffer.from(`${head}.${claims}`), publicKey,
    Buffer.from(signature, 'base64url')));
  assert.equal(JSON.parse(Buffer.from(claims, 'base64url')).aud, 'localhost');
});
