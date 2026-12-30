// Questions on the terminal. Piped input works too, one answer per line.
import { createInterface } from 'node:readline';
import { Writable } from 'node:stream';

export function prompter() {
  let hidden = false;
  const output = new Writable({
    write(chunk, encoding, done) {
      if (!hidden) process.stdout.write(chunk, encoding);
      done();
    },
  });
  const rl = createInterface({ input: process.stdin, output, terminal: process.stdin.isTTY });
  const lines = rl[Symbol.asyncIterator]();

  async function ask(question, { secret = false } = {}) {
    process.stdout.write(question);
    hidden = secret;
    const { value, done } = await lines.next();
    hidden = false;
    if (secret) process.stdout.write('\n');
    if (done) throw new Error('no answer');
    return value.trim();
  }
  return { ask, close: () => rl.close() };
}
