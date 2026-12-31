import { markRaw, reactive, ref } from "vue";
import { LostSession, Refused, affected, connected, createDraft, receipt, save, snapshot, upload,
  type ActionRequest, type CreateRequest, type Edit, type FieldInfo, type Notice, type PlaceEdit, type PropertiesEdit, type Person, type Address, type Verification, type PersonEdit, type Receipt, type RequestKey, type Saved, type SaveRequest,
  type Snapshot, type TextOp } from "./api";
import { changed as withProperties, current, same as sameProperties } from "./properties";

// Edits live only in this page's memory, never in storage. They survive a
// hidden tab, and are dropped with the session that made them.
interface Attempt<T extends RequestKey> { request: T; at: number; uncertain: boolean; confirmed?: Receipt }
interface Staging extends RequestKey { file: File; revision?: string; replaces?: Replaced; failed?: boolean }
export interface PersonForm {
  delivery: NonNullable<Person["delivery"]>; address: Address;
  check: Verification["method"]; numbers: string[];
  before?: string; warning?: string; id?: string; kind: PersonEdit["kind"]; name: string; email: string; order: string; code: string; clear: boolean }
export interface Replaced { revision: string; id: string; deleteIds: string[] }
export interface Work {
  id: string;
  base?: Snapshot;
  revision: string;
  pending: Edit[];
  // A save whose answer isn't known yet. Only these exact bytes are repeated.
  attempt?: Attempt<SaveRequest>;
  // A file on its way to the server. The edit that uses it comes after.
  upload?: Staging;
  fileChanged?: boolean;
  // A person being typed, not applied yet.
  form?: PersonForm;
  badCode?: boolean;
  // -1 for delivery, otherwise the index of the check number.
  badNumber?: number;
  // Settings of fields being typed, by the field's ID, not applied yet.
  originals?: Record<string, PropertiesEdit>;
  settings?: Record<string, PropertiesEdit>;
  // Sent envelopes can have a pending action but never draft edits.
  staging?: boolean;
  // An action whose outcome isn't known yet. Nothing repeats it by itself.
  action?: Attempt<ActionRequest>;
  // The server refused the last edits of fields for good. They are dropped.
  refused?: boolean;
  state: "saved" | "unsaved" | "saving" | "failed" | "conflict";
  // Set when the person has to decide. Nothing is written until then.
  halted?: "changed" | "expired" | "gone";
  fresh?: Snapshot;
}

const works = reactive(new Map<string, Work>());
const runs = new WeakMap<Work, Promise<Saved | undefined>>();
export const retention = 24 * 60 * 60 * 1000;
const longest = 10_000;
// The file of a draft that doesn't exist yet, or may.
export interface Creation extends RequestKey { file: File; attempt?: Attempt<CreateRequest> }
export const creation = ref<Creation>();
let owner: string | undefined;
let expiry: ReturnType<typeof setTimeout> | undefined;

export function keep(scope?: string, remaining = 0) {
  if (scope === undefined || scope !== owner) {
    works.clear();
    creation.value = undefined;
    resetSettings();
  }
  owner = scope;
  clearTimeout(expiry);
  if (scope !== undefined) expiry = setTimeout(keep, remaining);
}

export function track(fresh: Snapshot) {
  const work = works.get(fresh.id);
  if (work && edited(work)) {
    if (work.halted === "gone") return;
    if (work.halted || !fresh.rights.includes("save") || (!work.attempt && work.revision !== fresh.revision)) {
      release(work);
      work.halted ??= "changed";
      work.state = "conflict";
      work.fresh = fresh;
    } else work.base = fresh;
    return;
  }
  if (work?.staging) {
    work.base = fresh;
    work.revision = fresh.revision;
  } else if (fresh.rights.includes("save")) works.set(fresh.id, start(fresh, work));
  else works.delete(fresh.id);
}

export function stageAction(fresh: Snapshot) {
  works.set(fresh.id, { ...start(fresh), staging: true });
}

function start(fresh: Snapshot, old?: Work): Work {
  const work: Work = { id: fresh.id, base: fresh, revision: fresh.revision, pending: [], state: "saved",
    action: old?.action, upload: old?.upload, fileChanged: old?.fileChanged, form: old?.form,
    badNumber: old?.badNumber, badCode: old?.badCode,
    settings: old?.settings, originals: old?.originals };
  checkFile(work);
  return work;
}

export function work(id: string) { return works.get(id); }
export function abandon(id: string) { works.delete(id); }
export function opened(): string | undefined { return works.keys().next().value; }
export function changed(work: Work) {
  return !!work.staging || !!work.action || !!work.upload || !!work.form || Object.keys(work.settings ?? {}).length > 0 || edited(work);
}
/** Whether files and people can change. One such change at a time, made on what is shown. */
export function ready(work: Work) {
  return !work.staging && !work.upload && work.state !== "saving" && work.state !== "failed" && work.pending.every(e => "value" in e);
}
/** Whether fields can be placed. That doesn't wait for the save of others. */
export function placeable(work: Work) {
  const all = [...work.attempt?.request.batch.edits ?? [], ...work.pending];
  return !work.staging && !work.upload && !work.halted && work.state !== "failed" && all.every(e => "value" in e || ofField(e));
}
type FieldEdit = PlaceEdit | PropertiesEdit | Edit & { op: "duplicate" | "delete" };
const ofField = (e: Edit): e is FieldEdit => ["place", "properties", "duplicate", "delete"].includes(e.op);
function edited(work: Work) {
  return !!work.attempt || !!work.halted || work.pending.length > 0;
}
/** The open page and form of the account settings. Like other edits, they outlive a hidden tab.
    `unsure` is set while a change has no answer. */
export const settings = ref<{ part?: string; draft?: unknown; original?: string; unsure?: boolean }>({});
export const editingSettings = ref(false);
export function resetSettings(part?: string) {
  settings.value = { part };
  editingSettings.value = false;
}
export function dirty() { return editingSettings.value || !!creation.value || [...works.values()].some(changed); }

type Variant<O extends Edit["op"]> = Edit & { op: O };
interface Rule<E extends Edit> {
  // Edits of one op with different targets are independent.
  target(edit: E): string;
  matches(snapshot: Snapshot, edit: E): boolean;
  valid(edit: E): boolean;
  replaces: boolean;
}
const text = (read: (s: Snapshot) => string, most = Infinity): Rule<Variant<TextOp>> => ({
  target: () => "envelope", matches: (s, e) => read(s) === e.value,
  valid: e => [...e.value].length <= most, replaces: true,
});
const texts: Record<TextOp, (snapshot: Snapshot) => string> = { setBrand: s => s.brand?.id ?? "", setSubject: s => s.subject, setMessage: s => s.message };
// What is switched off has no numbers.
function plain(of: Notice): Notice {
  const none = { remind: false, delay: 0, repeat: 0, expire: false, days: 0, warn: 0 };
  if (of.defaults) return { defaults: true, ...none };
  return { ...none, defaults: false, ...of.remind && { remind: true, delay: of.delay, repeat: of.repeat },
    ...of.expire && { expire: true, days: of.days, warn: of.warn } };
}
const same = (f: FieldInfo, e: PlaceEdit) => f.ownerId === e.ownerId && f.documentId === e.documentId && f.page === e.page
  && (["x", "y", "width", "height"] as const).every(k => f.box[k] === e.box[k]);
const whole = (n: number) => Number.isInteger(n) && n >= 0 && n <= 3650;
const rules: { [O in Edit["op"]]: Rule<Variant<O>> } = {
  setBrand: text(texts.setBrand),
  setSubject: text(texts.setSubject),
  setMessage: text(texts.setMessage, longest),
  notices: { target: () => "envelope", replaces: true,
    matches: (s, e) => JSON.stringify(plain(s.notice)) === JSON.stringify(plain(e.value)),
    valid: ({ value: v }) => [v.delay, v.repeat, v.days, v.warn].every(whole) && (!v.expire || v.warn < v.days) },
  addFile: { target: e => e.handle, matches: () => false, valid: () => true, replaces: false },
  orderFiles: { target: () => "envelope", valid: () => true, replaces: true,
    matches: (s, e) => s.documents.map(d => d.id).join() === e.ids.join() },
  replaceFile: { target: e => e.id, matches: () => false, valid: () => true, replaces: true },
  removeFile: { target: e => e.id, valid: () => true, replaces: true,
    matches: (s, e) => !s.documents.some(d => d.id === e.id) },
  person: { target: e => e.id ?? JSON.stringify([e.kind, e.name, e.email, e.order]), valid: () => true, replaces: true,
    matches: (s, e) => e.accessCode === undefined && s.people.some(p => p.id === e.id && p.kind === e.kind
      && p.name === e.name && p.email === e.email && p.order === e.order && sameContact(p, e)) },
  place: { target: e => e.id ?? JSON.stringify(e), valid: () => true, replaces: true,
    matches: (s, e) => s.fields.some(f => f.id === e.id && same(f, e)) },
  properties: { target: e => e.id, valid: () => true, replaces: true,
    matches: (s, e) => s.fields.some(f => f.id === e.id && sameProperties(current(f, s.fields), e)) },
  // Two copies at one place are two fields.
  duplicate: { target: e => JSON.stringify([e.id, e.box]), valid: () => true, replaces: false, matches: () => false },
  delete: { target: e => e.id, valid: () => true, replaces: true, matches: (s, e) => !s.fields.some(f => f.id === e.id) },
  removePerson: { target: e => e.id, valid: () => true, replaces: true,
    matches: (s, e) => !s.people.some(p => p.id === e.id) },
};
// The rule of an edit's own op takes that edit.
const rule = (edit: Edit) => rules[edit.op] as Rule<Edit>;

export function key(edit: Edit) { return edit.op + ":" + rule(edit).target(edit); }
export function stored(from: Snapshot | undefined, op: TextOp) {
  return from ? texts[op](from) : "";
}

export function local(work: Work, op: TextOp) {
  const all = merge(work.attempt?.request.batch.edits ?? [], work.pending);
  const edit = all.find((e): e is Variant<TextOp> => e.op === op);
  return edit ? edit.value : stored(work.base, op);
}

/** The fields as they will be when all is saved. A new one has no ID yet. */
export function fields(work: Work): FieldInfo[] {
  const edits = merge(work.attempt?.request.batch.edits ?? [], work.pending).filter(ofField);
  return edits.reduce(apply, work.base?.fields ?? []);
}
function apply(all: FieldInfo[], edit: FieldEdit): FieldInfo[] {
  if (edit.op === "properties") return withProperties(all, edit);
  if (edit.op === "place") {
    const { op: _, id, ...spot } = edit;
    if (!id) return [...all, { id: "", label: "", source: "ordinary", props: {}, ...spot }];
    return all.map(f => f.id === id ? { ...f, shown: undefined, ...spot } : f);
  }
  const field = all.find(f => f.id === edit.id);
  if (!field) return all;
  const mine = (f: FieldInfo) => f === field || (!!field.groupId && f.groupId === field.groupId);
  if (edit.op === "delete") return all.filter(f => !mine(f));
  const [dx, dy] = [edit.box.x - field.box.x, edit.box.y - field.box.y];
  return [...all, ...all.filter(mine).map(f => ({ ...f, shown: undefined, id: "", groupId: undefined, box: { ...f.box, x: f.box.x + dx, y: f.box.y + dy } }))];
}

export function notice(work: Work) {
  const all = merge(work.attempt?.request.batch.edits ?? [], work.pending);
  return all.find((e): e is Variant<"notices"> => e.op === "notices")?.value ?? work.base?.notice;
}
export function setNotice(work: Work, value: Notice) {
  enqueue(work.id, [{ op: "notices", value: plain(value) }]);
}
export const isText = (edit: Edit): edit is Variant<TextOp> => edit.op in texts;

export function valid(edit: Edit) {
  return rule(edit).valid(edit);
}

export function contact(p?: Person) {
  return { delivery: p?.delivery ?? "email", address: { countryCode: p?.address?.countryCode ?? "", number: p?.address?.number ?? "" },
    check: p?.verification?.method ?? "none", numbers: p?.verification && p.verification.method !== "none" ? [...p.verification.numbers] : [""] };
}

export function sameContact(p: Person | undefined, edit: Pick<PersonEdit, "delivery" | "check">) {
  const saved = contact(p);
  const { delivery, check } = edit;
  return (!delivery || (delivery.method === saved.delivery && (delivery.method === "email"
    || (delivery.address.countryCode === saved.address.countryCode && delivery.address.number === saved.address.number))))
    && (!check || (check.method === saved.check && (check.method === "none"
      || JSON.stringify(check.numbers) === JSON.stringify(saved.numbers))));
}

function merge(older: Edit[], newer: Edit[]) {
  const all = [...older, ...newer];
  return all.filter((e, i) => {
    if (!rule(e).replaces || (e.op === "place" && !e.id)) return true;
    for (const next of all.slice(i + 1)) {
      // A copy sees all settings and positions up to this point, including other options.
      if (ofField(e) && next.op === "duplicate") break;
      if (key(next) === key(e)) return false;
    }
    return true;
  });
}

function needed(work: Work, e: Edit, i: number, edits: Edit[]) {
  return work.attempt || !work.base || (ofField(e) && edits.slice(0, i).some(p => key(p) === key(e)))
    || !rule(e).matches(work.base, e);
}

export function enqueue(id: string, edits: Edit[]): void {
  const work = works.get(id);
  if (!work || work.staging) return;
  work.refused = false;
  work.badCode = false;
  work.badNumber = undefined;
  work.pending = merge(work.pending, edits)
    .filter((e, i, all) => needed(work, e, i, all));
  if (work.state === "saving" || work.halted) return;
  work.state = edited(work) ? "unsaved" : "saved";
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

export async function flushAll() {
  await Promise.all([...works.keys()].map(id => flush(id).catch(() => {})));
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
      if (!alive(work) || work.halted || !answer) break;
      saved = answer;
      acknowledge(work, saved);
    }
  } catch (error) {
    if (error instanceof LostSession) {
      // Whoever ends the session drops the edits, and says so.
      if (alive(work)) work.state = "unsaved";
      throw error;
    }
    if (alive(work) && (!work.halted || (error instanceof Refused && error.code === "ENVELOPE_DOES_NOT_EXIST"))) await refused(work, error);
  }
  return alive(work) && !edited(work) ? saved : undefined;
}

function acknowledge(work: Work, saved: Saved) {
  work.attempt = undefined;
  work.base = saved.snapshot;
  work.pending = work.pending.filter((e, i, all) => needed(work, e, i, all));
  // Edits typed since then were made on our own save, not on what others did after it.
  work.revision = work.pending.length ? saved.ref.revision ?? saved.snapshot.revision : saved.snapshot.revision;
  work.state = work.pending.length ? "unsaved" : "saved";
}

// Sends a write, or finds out what became of one whose answer was lost.
async function settle<T extends RequestKey>(attempt: Attempt<T>, send: (request: T) => Promise<Saved>,
  live: () => boolean): Promise<Saved | Receipt | "expired" | undefined> {
  if (!attempt.uncertain) {
    attempt.uncertain = true;
    try {
      return await send(attempt.request);
    } catch (error) {
      if (error instanceof LostSession || (error instanceof Refused && error.final)) throw error;
    }
  }
  if (!live()) return;
  if (!attempt.confirmed) {
    if (Date.now() - attempt.at >= retention) return "expired";
    try {
      attempt.confirmed = await receipt(attempt.request);
    } catch (error) {
      if (!(error instanceof Refused) || error.status !== 404 || error.code === "ENVELOPE_DOES_NOT_EXIST") throw error;
      if (!live()) return;
      if (Date.now() - attempt.at >= retention) return "expired";
      return send(attempt.request);
    }
  }
  return attempt.confirmed;
}

async function deliver(work: Work, attempt: Attempt<SaveRequest>): Promise<Saved | undefined> {
  const answer = await settle(attempt, save, () => alive(work) && !work.halted);
  if (answer === "expired") return void await halt(work, "expired");
  if (!answer || "ref" in answer) return answer;
  return { ref: answer, snapshot: await snapshot(attempt.request) };
}

export function choose(file?: File) {
  creation.value = file && { file: markRaw(file), requestId: crypto.randomUUID() };
}

export class CreationExpired extends Error {}

/** The new draft's ID. After an error that isn't final, calling it again settles the same draft. */
export async function create(): Promise<string | undefined> {
  const item = creation.value;
  if (!item) return;
  const live = () => creation.value === item;
  try {
    if (!item.attempt) {
      const { handle } = await upload(item);
      if (!live()) return;
      item.attempt = { at: Date.now(), uncertain: false, request: { handle, requestId: crypto.randomUUID() } };
    }
    const answer = await settle(item.attempt, createDraft, live);
    if (answer === "expired") {
      if (live()) choose();
      throw new CreationExpired();
    }
    if (!answer || !live()) return;
    creation.value = undefined;
    return "ref" in answer ? answer.ref.id : answer.id;
  } catch (error) {
    // Nothing was created, and the staged file may be gone.
    if (live() && error instanceof Refused && error.final) choose(item.file);
    throw error;
  }
}

export function attach(id: string, file: File, replaces?: Replaced): Promise<void> {
  const work = works.get(id);
  if (!work || work.upload) return Promise.resolve();
  work.fileChanged = false;
  work.upload = { file: markRaw(file), requestId: crypto.randomUUID(), replaces };
  return send(id);
}

function agrees(fresh: Snapshot, old: Replaced) {
  const doc = fresh.documents.find(d => d.id === old.id);
  const ids = affected(old.id, fresh.dependencies).sort();
  return doc && (doc.source ?? doc.revision) === old.revision &&
    JSON.stringify(ids) === JSON.stringify([...old.deleteIds].sort());
}

function checkFile(work: Work) {
  const old = work.upload?.replaces;
  if (!old || (work.base && agrees(work.base, old))) return true;
  work.upload = undefined;
  work.fileChanged = true;
  return false;
}

/** Uploads the attached file and saves the edit that uses it. After a failure it can be called again. */
export async function send(id: string): Promise<void> {
  const item = works.get(id)?.upload;
  if (!item) return;
  // Loading a newer version replaces the work, but not its upload.
  const current = () => {
    const work = works.get(id);
    if (!work || work.upload !== item) return;
    if (!checkFile(work)) return;
    return work;
  };
  item.failed = false;
  try {
    await flush(id);
    const work = current();
    if (!work) return;
    if (edited(work)) {
      item.failed = true;
      return;
    }
    // A repeat is the same request, whatever was saved since.
    item.revision ??= work.revision;
    const { handle } = await upload({ ...item, envelopeId: id, revision: item.revision });
    const now = current();
    if (!now) return;
    now.upload = undefined;
    enqueue(id, [item.replaces ? { op: "replaceFile", id: item.replaces.id, deleteIds: item.replaces.deleteIds, handle } : { op: "addFile", handle }]);
    await flush(id);
  } catch (error) {
    if (error instanceof LostSession) throw error;
    if (!current()) return;
    item.failed = true;
    if (!(error instanceof Refused) || !error.final) return;
    item.requestId = crypto.randomUUID();
    item.revision = undefined;
    if (error.code === "ENVELOPE_DOES_NOT_EXIST") gone(id);
    else if (error.status === 412) await reload(id);
  }
}

async function reload(id: string) {
  try {
    track(await snapshot({ id }));
  } catch (error) {
    if (error instanceof LostSession) throw error;
  }
}

export function detach(id: string) {
  const work = works.get(id);
  if (work) work.upload = undefined;
}

async function refused(work: Work, error: unknown) {
  work.state = "failed";
  if (!(error instanceof Refused) || !error.final) return;
  if (error.code === "ENVELOPE_DOES_NOT_EXIST") await halt(work, "gone");
  else if (work.attempt?.confirmed) return;
  else if (error.status === 412 || error.code === "ENVELOPE_INVALID_STATUS") await halt(work, "changed");
  else {
    if (error.badCode || error.badNumber !== undefined) {
      release(work);
      // The person's form comes back with it, also if the save was a later attempt.
      const invalidPerson = (e: Edit): e is PersonEdit => e.op === "person" && (error.badCode ? !!e.accessCode
        : error.badNumber === -1 ? !!e.delivery : !!e.check);
      const edit = work.pending.find(invalidPerson);
      const now = work.base?.people.find(p => p.id === edit?.id);
      if (edit) {
        const fields = contact(now);
        if (edit.delivery) {
          fields.delivery = edit.delivery.method;
          if (edit.delivery.method !== "email") fields.address = edit.delivery.address;
        }
        if (edit.check) {
          fields.check = edit.check.method;
          if (edit.check.method !== "none") fields.numbers = edit.check.numbers;
        }
        work.form ??= { ...fields, before: JSON.stringify(now), id: edit.id, kind: edit.kind, name: edit.name, email: edit.email,
          order: String(edit.order), code: edit.accessCode ?? "", clear: edit.accessCode === "" };
      }
      work.pending = work.pending.filter(e => e !== edit);
      work.badCode = error.badCode;
      work.badNumber = error.badNumber;
      work.state = edited(work) ? "unsaved" : "saved";
      return;
    }
    refuse(work);
  }
}

/** One refused edit of a field doesn't stop the others. Typed settings stay to be corrected. */
function refuse(work: Work) {
  const attempted = work.attempt?.request.batch.edits ?? [];
  const mine = attempted.filter(ofField);
  if (!mine.length) return release(work);
  for (const edit of mine) {
    if (edit.op === "properties" && !work.settings?.[edit.id] &&
        !work.pending.some(e => key(e) === key(edit))) type(work, edit);
  }
  work.attempt = undefined;
  const later = work.pending.filter(e => !ofField(e) || !e.id || work.base?.fields.some(f => f.id === e.id));
  work.pending = merge(attempted.filter(e => !ofField(e)), later);
  work.refused = true;
  work.state = work.pending.length ? "failed" : "saved";
}

/** Keeps the settings of a field that aren't applied, or forgets them. */
export function type(work: Work, edit: PropertiesEdit | string, before?: PropertiesEdit) {
  if (typeof edit === "string") {
    if (work.originals) delete work.originals[edit];
  } else {
    const field = work.base?.fields.find(f => f.id === edit.id);
    if (field) (work.originals ??= {})[edit.id] ??= before ?? current(field, work.base!.fields);
  }
  const { [typeof edit === "string" ? edit : edit.id]: _, ...others } = work.settings ?? {};
  work.settings = typeof edit === "string" ? others : { ...others, [edit.id]: edit };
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
    // The upload may have succeeded just before a conflicting save.
    work.pending = work.pending.filter(e => {
      if (e.op !== "replaceFile") return true;
      const doc = work.base?.documents.find(d => d.id === e.id);
      if (doc && agrees(fresh, { ...e, revision: doc.source ?? doc.revision })) return true;
      work.fileChanged = true;
      return false;
    });
    if (work.pending.every(e => rule(e).matches(fresh, e))) works.set(work.id, start(fresh, work));
  } catch (error) {
    if (error instanceof LostSession) throw error;
    if (error instanceof Refused && error.code === "ENVELOPE_DOES_NOT_EXIST") gone(work.id);
  }
}

export async function reapply(fresh: Snapshot, selected: Edit[]): Promise<void> {
  const work = works.get(fresh.id);
  if (!work || work.halted === "gone" || work.fresh?.revision !== fresh.revision
    || !fresh.rights.includes("save") || !selected.length || !selected.every(valid)) return;
  works.set(fresh.id, start(fresh, work));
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
  item.base = item.fresh = item.upload = item.form = item.settings = item.originals = undefined;
  item.revision = "";
  // Nobody can send it any more.
  item.pending = item.pending.map(e => e.op === "person" ? { ...e, accessCode: undefined, delivery: undefined, check: undefined } : e);
  if (!item.pending.length) return abandon(id);
  item.state = "conflict";
  item.halted = "gone";
}
