import { exit, type Exit } from "./api";

const path = () => /^\/console\/visit\/[^/]+\//.exec(location.pathname)?.[0];

/** Whether an application opened this page. Such a visit has its own API and no login. */
export function visiting() { return path() !== undefined; }
export function base() { return (path() ?? "/console/") + "api/"; }

/** Even an active visit is over after this. */
export const longest = 2 * 60 * 60 * 1000;

let way: Exit | undefined;
/** Remembers how the server ended the visit. */
export function ended(by: Exit) { way = by; }

/** Goes back to the application. False if there is no way back, or no answer. */
export async function leave(): Promise<boolean> {
  const { redirect } = way ?? await exit().catch((): Exit => ({}));
  way = undefined;
  if (redirect === undefined) return false;
  location.replace(redirect);
  return true;
}
