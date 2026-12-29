import { fileURLToPath } from 'node:url';
import { join } from 'node:path';

export const ROOT = fileURLToPath(new URL('..', import.meta.url));
export const STATE = join(ROOT, '.state'); // keys and passwords; never committed
export const SECRETS = join(STATE, 'secrets');
export const SIGNED = join(ROOT, 'signed-docs');
export const PORT = 8443;
