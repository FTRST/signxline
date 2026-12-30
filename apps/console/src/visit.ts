import { shallowRef } from "vue";
import { exit, type Exit, type Session, type VisitInfo } from "./api";

const path = () => /^\/console\/visit\/[^/]+\//.exec(location.pathname)?.[0];

/** Whether an application opened this page. Such a visit has its own API and no login. */
export function visiting() { return path() !== undefined; }
export function base() { return (path() ?? "/console/") + "api/"; }

/** Even an active visit is over after this. */
export const longest = 2 * 60 * 60 * 1000;

/** The visit that is shown. */
export const shown = shallowRef<VisitInfo>();
/** The envelope that the visit begins with, until the visitor leaves it. */
export const first = shallowRef<string>();

/** Shows what the server says of the visit. Its start counts once. */
export function openVisit({ visit }: Session) {
  if (!shown.value && visit?.start !== "list") first.value = visit?.targetId;
  shown.value = visit;
}

let way: Exit | undefined;
/** Remembers how the server ended the visit. */
export function ended(by: Exit) { way = by; }

/** Whether the server has just ended the visit because of what was done here. */
export function done() { return way !== undefined; }

/** The way back, for a visitor who is to read something first. */
export const waiting = shallowRef<string>();

/** Goes back to the application, or says why the visitor stays: it is `done`,
    it is `over`, this page never got to show it, or the server gives no answer. */
export async function leave(hold = false): Promise<"left" | "done" | "over" | "unknown" | "offline"> {
  // The server answers alike for a visit that is over and one that it can't tie to this browser.
  const stay = way ? "done" : shown.value ? "over" : "unknown";
  try {
    const { redirect } = way ?? await exit();
    if (redirect === undefined) return stay;
    if (hold) waiting.value = redirect;
    else location.replace(redirect);
    return hold ? stay : "left";
  } catch {
    return "offline";
  } finally {
    way = undefined;
  }
}
