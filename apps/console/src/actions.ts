import { LostSession, Refused, confirm, receipt, snapshot, type ActionRequest, type Correction, type Person, type Snapshot } from "./api";
import { retention, work, type Work } from "./queue";
import { ended } from "./visit";

/** `unknown`: no answer came, and the server has no record of the action either. `expired`: it can't be known any more. */
export type Outcome = Snapshot | "unknown" | "expired";

/** Does what was confirmed, or finds out what became of an earlier try. An
 *  action with an unknown outcome is repeated only by calling this again, and
 *  then as the same request, which the server does once at most. */
export async function act(target: Work, request?: Omit<ActionRequest, "requestId">): Promise<Outcome> {
  if (request && !target.action) {
    target.action = { at: Date.now(), uncertain: false, request: { ...request, requestId: crypto.randomUUID() } };
  }
  const attempt = target.action;
  if (!attempt) throw new Error("Nothing to do");
  // Loading a newer version replaces the work, but not its action.
  const forget = () => {
    const now = work(target.id);
    if (now?.action?.request.requestId === attempt.request.requestId) now.action = undefined;
  };
  try {
    if (attempt.uncertain) {
      const found = await outcome(attempt.request);
      if (found) return forget(), found;
      if (Date.now() - attempt.at >= retention) return forget(), "expired";
    }
    attempt.uncertain = true;
    const saved = await confirm(attempt.request);
    forget();
    if (saved.exit) {
      ended(saved.exit);
      throw new LostSession("exit");
    }
    return saved.snapshot;
  } catch (error) {
    if (error instanceof LostSession) throw error;
    if (error instanceof Refused && error.final) {
      forget();
      throw error;
    }
  }
  try {
    const found = await outcome(attempt.request);
    if (found) return forget(), found;
  } catch (error) {
    if (error instanceof LostSession || (error instanceof Refused && error.code === "ENVELOPE_DOES_NOT_EXIST")) throw error;
  }
  return "unknown";
}

async function outcome(request: ActionRequest): Promise<Snapshot | undefined> {
  try {
    await receipt(request);
  } catch (error) {
    if (error instanceof Refused && error.status === 404 && error.code !== "ENVELOPE_DOES_NOT_EXIST") return;
    throw error;
  }
  return snapshot(request);
}

export function differences(before: Person[], after: Correction[]): Correction[] {
  return after.filter(row => {
    const old = before.find(p => p.id === row.id);
    return old && (row.name !== old.name || row.email !== old.email || row.order !== old.order);
  });
}
