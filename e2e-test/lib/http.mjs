// HTTPS to the local server, trusting only its own test certificate authority.
import { readFileSync } from 'node:fs';
import { request as https } from 'node:https';
import { join } from 'node:path';
import { PORT, SECRETS } from './paths.mjs';

export function request(path, { method = 'GET', headers = {}, body } = {}) {
  return new Promise((resolve, reject) => {
    const options = {
      host: 'localhost', port: PORT, path, method, headers,
      ca: readFileSync(join(SECRETS, 'ca.crt')),
    };
    const req = https(options, (res) => {
      const chunks = [];
      res.on('data', (chunk) => chunks.push(chunk));
      res.on('end', () => resolve({ status: res.statusCode, body: Buffer.concat(chunks) }));
      res.on('error', reject);
    });
    req.setTimeout(150_000, () => req.destroy(new Error('the server did not answer')));
    req.on('error', reject);
    req.end(body);
  });
}
