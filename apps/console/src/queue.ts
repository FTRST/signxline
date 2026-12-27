import { reactive } from "vue";
import { LostSession, Refused, connected, receipt, save, snapshot,
  type Edit, type Saved, type SaveRequest, type Snapshot } from "./api";

// Edits live only in this page's memory, never in storage. They survive a
// hidden tab, and are dropped with the session that made them.
export interface Work {
  id: string;
  base?: Snapshot;
  revision: string;
  pending: Edit[];
  // A save whose answer isn't known yet. Only these exact bytes are repeated.
  attempt?: { request: SaveRequest; at: number; uncertain: boolean };
  state: "saved" | "unsaved" | "saving" | "failed" | "conflict";
  // Set when the person has to decide. Nothing is written until then.
  halted?: "changed" | "expired" | "gone";
  fresh?: Snapshot;
}

const works = reactive(new Map<string, Work>());
const runs = new WeakMap<Work, Promise<Saved | undefined>>();
const retention = 24 * 60 * 60 * 1000;
const longest = 10_000;
let owner: string | undefined;
let expiry: ReturnType<typeof setTimeout> | undefined;

export function keep(scope?: string, remaining = 0) {
  if (scope === undefined || scope !== owner) works.clear();
  owner = scope;
  clearTimeout(expiry);
  if (scope !== undefined) expiry = setTimeout(keep, remaining);
}

export function track(fresh: Snapshot) {
  const work = works.get(fresh.id);
  if (work && changed(work)) return;
  if (fresh.rights.includes("save")) works.set(fresh.id, start(fresh));
  else works.delete(fresh.id);
}

function start(fresh: Snapshot): Work {
  return { id: fresh.id, base: fresh, revision: fresh.revision, pending: [], state: "saved" };
}

export function work(id: string) { return works.get(id); }
export function abandon(id: string) { works.delete(id); }
export function opened(): string | undefined { return works.keys().next().value; }
export function changed(work: Work) {
  return !!work.attempt || !!work.halted || work.pending.length > 0;
}
export function dirty() { return [...works.values()].some(changed); }

export function stored(from: Snapshot | undefined, op: Edit["op"]) {
  if (!from) return "";
  return op === "setSubject" ? from.subject : from.message;
}

export function local(work: Work, op: Edit["op"]) {
  const edit = merge(work.attempt?.request.batch.edits ?? [], work.pending).find(e => e.op === op);
  return edit ? edit.value : stored(work.base, op);
}

export function valid(edit: Edit) {
  return edit.op !== "setMessage" || [...edit.value].length <= longest;
}

function merge(older: Edit[], newer: Edit[]) {
  return [...older.filter(o => !newer.some(n => n.op === o.op)), ...newer];
}

export function enqueue(id: string, edits: Edit[]): void {
  const work = works.get(id);
  if (!work) return;
  work.pending = merge(work.pending, edits)
    .filter(e => work.attempt || e.value !== stored(work.base, e.op));
  if (work.state === "saving" || work.halted) return;
  work.state = changed(work) ? "unsaved" : "saved";
}

export function flush(id: string): Promise<Saved | undefined> {
  const work = works.get(id);
  if (!work) return Promise.resolve(undefined);
  let run = runs.get(work);
  if (!run) {
    run = drain(work).finally(() => runs.delete(work));
    runs.set(work, run);
  }
  return run;
}

export function flushAll() {
  for (const id of works.keys()) flush(id).catch(() => {});
}

function alive(work: Work) { return works.get(work.id) === work && work.halted !== "gone"; }

async function drain(work: Work): Promise<Saved | undefined> {
  let saved: Saved | undefined;
  try {
    if (work.halted && !work.fresh) await halt(work, work.halted);
    while (alive(work) && !work.halted && (work.attempt || work.pending.length)) {
      if (!connected() || (!work.attempt && !work.pending.every(valid))) {
        work.state = "unsaved";
        break;
      }
      if (!work.attempt) {
        work.attempt = { at: Date.now(), uncertain: false, request: {
          id: work.id, revision: work.revision, requestId: crypto.randomUUID(),
          batch: { edits: work.pending },
        } };
        work.pending = [];
      }
      work.state = "saving";
      const answer = await deliver(work, work.attempt);
      if (!alive(work) || !answer) break;
      saved = answer;
      acknowledge(work, saved);
    }
  } catch (error) {
    if (error instanceof LostSession) {
      if (alive(work)) works.clear();
      throw error;
    }
    if (alive(work)) await refused(work, error);
  }
  return saved;
}

function acknowledge(work: Work, saved: Saved) {
  work.attempt = undefined;
  work.base = saved.snapshot;
  work.pending = work.pending.filter(e => e.value !== stored(work.base, e.op));
  // Edits typed since then were made on our own save, not on what others did after it.
  work.revision = work.pending.length ? saved.ref.revision ?? saved.snapshot.revision : saved.snapshot.revision;
  work.state = work.pending.length ? "unsaved" : "saved";
}

async function deliver(work: Work, attempt: NonNullable<Work["attempt"]>): Promise<Saved | undefined> {
  if (!attempt.uncertain) {
    attempt.uncertain = true;
    try {
      return await save(attempt.request);
    } catch (error) {
      if (error instanceof LostSession || (error instanceof Refused && error.final)) throw error;
    }
  }
  if (!alive(work)) return;
  if (Date.now() - attempt.at >= retention) {
    await halt(work, "expired");
    return;
  }
  try {
    const ref = await receipt(attempt.request);
    return { ref, snapshot: await snapshot(attempt.request) };
  } catch (error) {
    if (!(error instanceof Refused) || error.status !== 404) throw error;
  }
  if (alive(work)) return save(attempt.request);
}

async function refused(work: Work, error: unknown) {
  work.state = "failed";
  if (!(error instanceof Refused) || !error.final) return;
  if (error.code === "ENVELOPE_DOES_NOT_EXIST") await halt(work, "gone");
  else if (error.status === 412 || error.code === "ENVELOPE_INVALID_STATUS") await halt(work, "changed");
  else release(work);
}

function release(work: Work) {
  work.pending = merge(work.attempt?.request.batch.edits ?? [], work.pending);
  work.attempt = undefined;
}

async function halt(work: Work, why: NonNullable<Work["halted"]>) {
  if (why === "gone") return gone(work.id);
  release(work);
  work.halted = why;
  work.state = "conflict";
  try {
    const fresh = await snapshot(work);
    if (!alive(work)) return;
    work.fresh = fresh;
    if (work.pending.every(e => e.value === stored(fresh, e.op))) works.set(work.id, start(fresh));
  } catch (error) {
    if (error instanceof LostSession) throw error;
    if (error instanceof Refused && error.code === "ENVELOPE_DOES_NOT_EXIST") gone(work.id);
  }
}

export async function reapply(fresh: Snapshot, selected: Edit[]): Promise<void> {
  const work = works.get(fresh.id);
  if (!work || work.halted === "gone" || work.fresh?.revision !== fresh.revision
    || !fresh.rights.includes("save") || !selected.length || !selected.every(valid)) return;
  works.set(fresh.id, start(fresh));
  enqueue(fresh.id, selected);
  await flush(fresh.id);
}

export function discard(id: string) {
  const work = works.get(id);
  if (!work) return;
  works.delete(id);
  if (work.fresh) track(work.fresh);
}

export function gone(id: string) {
  const item = work(id);
  if (!item) return;
  release(item);
  item.base = item.fresh = undefined;
  item.revision = "";
  if (!item.pending.length) return abandon(id);
  item.state = "conflict";
  item.halted = "gone";
}
