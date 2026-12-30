// The user's mail config, and the server config made from it.
const KEYS = ['host', 'port', 'tls', 'user', 'from'];

// Reads flat `key: value` YAML, which is all the mail config needs.
export function parseMailConfig(text) {
  const mail = {};
  for (const [i, raw] of text.split('\n').entries()) {
    const line = raw.replace(/(^|\s)#.*$/, '').trim();
    if (!line) continue;
    const match = /^([a-z_]+):\s*(.*)$/.exec(line);
    if (!match) throw new Error(`mail config line ${i + 1}: expected "key: value"`);
    const [, key, value] = match;
    if (key === 'password') {
      throw new Error('mail config: take the password out. The script asks for it.');
    }
    if (!KEYS.includes(key)) throw new Error(`mail config: unknown key "${key}"`);
    mail[key] = value.replace(/^(["'])(.*)\1$/, '$2');
  }
  for (const key of ['host', 'user', 'from']) {
    if (!mail[key]) throw new Error(`mail config: "${key}" is missing`);
  }
  mail.tls ||= 'starttls';
  if (mail.port !== undefined) {
    if (!/^\d+$/.test(mail.port)) throw new Error('mail config: "port" must be a number');
    mail.port = Number(mail.port);
  }
  return mail;
}

export const address = (from) => /<([^>]+)>/.exec(from)?.[1] ?? from.trim();

// The server reads YAML, and JSON is valid YAML.
export function serverConfig(mail, port) {
  return {
    server: {
      listen: '0.0.0.0:8443',
      tls: { cert_file: '/run/secrets/tls_cert', key_file: '/run/secrets/tls_key' },
    },
    store: {
      url: 'postgres://signxline@postgres:5432/signxline',
      password_file: '/run/secrets/db_password',
    },
    blobs: { kind: 'disk', path: '/data/blobs' },
    crypto: { master_key_file: '/run/secrets/master_key' },
    hosts: { oauth: ['localhost'], rest: ['localhost'] },
    convert: { gotenberg_url: 'http://gotenberg:3000' },
    signing: { url: `https://localhost:${port}` },
    email: { driver: 'smtp', ...mail },
    completion: { font_dir: '/usr/share/fonts/signxline' },
  };
}
