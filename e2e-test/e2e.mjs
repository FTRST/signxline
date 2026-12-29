#!/usr/bin/env node
// End-to-end email signing test. See README.md.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { parseArgs } from 'node:util';
import { download, send } from './lib/api.mjs';
import { parseMailConfig } from './lib/config.mjs';
import { ROOT } from './lib/paths.mjs';
import { textToPdf } from './lib/pdf.mjs';
import { prompter } from './lib/prompt.mjs';
import { apiState, checkPrerequisites, compose, down, register, startServer }
  from './lib/server.mjs';

const USAGE = `usage:
  node e2e.mjs --config mail.yaml   set up, send and save the signed document
  node e2e.mjs send                 send another
  node e2e.mjs download <id>        wait for an envelope and save it
  node e2e.mjs logs                 show the server's log
  node e2e.mjs down                 remove the server, its data and keys`;

async function askAndSend(prompt) {
  const pdf = textToPdf(readFileSync(join(ROOT, 'contract.txt'), 'utf8'));
  const name = await prompt.ask("Signer's name: ");
  const email = await prompt.ask("Signer's email: ");
  if (!name || !email.includes('@')) throw new Error('a name and an email address are needed');
  return send(pdf, name, email);
}

async function main() {
  const { values, positionals } = parseArgs({
    options: { config: { type: 'string' }, help: { type: 'boolean' } },
    allowPositionals: true,
  });
  const [command = 'run', id] = positionals;
  if (values.help) return console.log(USAGE);
  if (command === 'down') return down();
  if (command === 'logs') return compose(['logs', 'server'], { show: true });
  if (command === 'download' && id) return download(id);
  if (command !== 'send' && !(command === 'run' && values.config)) throw new Error(USAGE);

  const prompt = prompter();
  let envelopeId;
  try {
    if (command === 'send') {
      apiState();
    } else {
      const mail = parseMailConfig(readFileSync(values.config, 'utf8'));
      checkPrerequisites();
      // Google shows app passwords in groups of four; the spaces aren't part of it.
      const password = process.env.SIGNXLINE_EMAIL__PASSWORD
        || (await prompt.ask('Mail (app) password: ', { secret: true })).replace(/\s/g, '');
      if (!password) throw new Error('a password is needed');
      await startServer(mail, password);
      register(mail);
    }
    envelopeId = await askAndSend(prompt);
  } finally {
    prompt.close();
  }
  return download(envelopeId);
}

main().catch((error) => {
  console.error(error.stderr?.toString().trim() || error.message);
  process.exitCode = 1;
});
