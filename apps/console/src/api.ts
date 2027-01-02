import type { Box } from "../../page-layout/index.ts";
import { base } from "./visit";

export interface MembershipInfo { id: string; name: string; role: string }

export interface VisitInfo {
  kind: "sender" | "edit" | "correct" | "console";
  issuer: string; application: string; accountId: string; accountName: string; targetId?: string;
  /** `list`, `draft` or `documents` for an account, else the first step. */
  start: string;
  canReturn: boolean;
  /** What it can be left with, and the ways that lead on or back. */
  exits: ("save" | "cancel")[]; steps: ("forward" | "back")[];
  /** Saving hands the draft on instead of sending it. */
  continues: boolean;
  idleAt: string; endsAt: string;
}

export interface Session {
  mail?: boolean;
  step?: "Prepare" | "Tagger";
  visit?: VisitInfo;
  scope: string;
  account?: string;
  name?: string;
  csrf: string;
  accounts: MembershipInfo[];
  rights: string[];
  maxBytes: number;
  maxFiles: number;
  expiresAt: string;
}

export interface Summary {
  purgeAt?: string;
  id: string;
  subject: string;
  owner: string;
  status: string;
  nextPeople: string[];
  changedAt: string;
}

export interface Folders { names: string[] }

export interface ListQuery {
  folder?: string;
  status?: string;
  from?: string;
  to?: string;
  offset: number;
}

export interface Listing {
  rows: Summary[];
  total: number;
}

let current: Session | undefined;
let logoutId: string | undefined;
let requests = new AbortController();
// Saves go on while the page is hidden.
let saves = new AbortController();
const options = { cache: "no-store", mode: "same-origin", redirect: "error" } as const;

export function clearSession() {
  current = undefined;
  logoutId = undefined;
  cancelReads();
}

/** What becomes of a save without an answer is found out later. */
export function cancelSaves() {
  saves.abort();
  saves = new AbortController();
}

function cancelReads() {
  requests.abort();
  requests = new AbortController();
}

export class LostSession extends Error {}
export class Refused extends Error {
  constructor(readonly status: number, readonly code?: string, readonly wait?: number, readonly badCode = false, readonly badNumber?: number, readonly logo?: string) { super(String(status)); }
  /** The server decided and changed nothing. After any other answer the outcome is unknown. */
  get final() { return this.status >= 400 && this.status < 500 && ![408, 425, 429].includes(this.status); }
}

async function read<T>(name: "session" | "folders" | "envelopes", headers?: HeadersInit, query = ""): Promise<T> {
  const response = await fetch(`${base()}${name}${query}`, {
    ...options, headers, signal: requests.signal,
  });
  await check(response);
  return response.json();
}

async function check(response: Response) {
  if (response.ok) return;
  if (response.status === 401) throw new LostSession("401");
  let code: string | undefined;
  let badCode = false;
  let badNumber: number | undefined;
  let logo: string | undefined;
  try {
    const body = await response.json();
    code = body.errorCode;
    if (code === "INVALID_REQUEST_PARAMETER") {
      logo = /: logo\.(size|format|dimensions)$/.exec(body.message)?.[1];
      const field = /: (?:(?:additionalNotifications\.)?phoneNumber|check\.numbers\[(\d+)\])$/.exec(body.message);
      if (field) badNumber = field[1] === undefined ? -1 : Number(field[1]);
    }
    badCode = code === "INVALID_REQUEST_PARAMETER" && body.message?.endsWith(": accessCode");
  } catch { /* An error without a body, such as a 500. */ }
  if (response.status === 403 && code === "USER_LACKS_PERMISSIONS") throw new LostSession("403");
  const wait = Number(response.headers?.get("retry-after") ?? NaN);
  throw new Refused(response.status, code, wait >= 0 ? wait : undefined, badCode, badNumber, logo);
}

export function accept(identity: Session) { current = identity; }
export function connected() { return !!current?.account; }

export async function session(): Promise<Session> {
  clearSession();
  const { signal } = requests;
  const identity = await read<Session>("session");
  signal.throwIfAborted();
  return identity;
}

/** Asks again without disturbing what is under way. */
export function probe(): Promise<Session> { return read<Session>("session"); }

function binding(identity: Session) {
  const headers: Record<string, string> = { "X-Console-Scope": identity.scope };
  if (identity.account) headers["X-Console-Account"] = identity.account;
  return headers;
}

export function sessionAllows(operation: string) {
  return !current?.step || current.rights.includes(operation);
}

function envelopeHeaders() {
  if (!current?.account) throw new Error("Missing account");
  return binding(current);
}

function listHeaders() {
  if (!current?.account || !current.rights.includes("list")) throw new Error("Missing account");
  return binding(current);
}

export async function browse(input: ListQuery): Promise<Listing> {
  const query = new URLSearchParams({ offset: String(input.offset) });
  for (const key of ["folder", "status", "from", "to"] as const) {
    if (input[key]) query.set(key, input[key]);
  }
  return read<Listing>("envelopes", listHeaders(), "?" + query);
}

export async function folders(): Promise<Folders> {
  return read<Folders>("folders", listHeaders());
}

async function post(name: "logout" | "account", body: object) {
  if (!current) throw new Error("Missing session");
  const response = await fetch(`${base()}${name}`, {
    ...options, referrerPolicy: "same-origin", method: "POST", body: JSON.stringify(body),
    headers: { ...binding(current), "X-Request-ID": name === "logout" ? logoutId ??= crypto.randomUUID() : crypto.randomUUID(), "Content-Type": "application/json", "X-Console-CSRF": current.csrf },
  });
  if (!response.ok) throw new Error(String(response.status));
  return response;
}

export async function logout(): Promise<void> {
  cancelReads();
  await post("logout", {});
}

export interface AccountChoice { accountId: string }

export async function switchAccount(input: AccountChoice): Promise<Session> {
  const previous = current?.scope;
  const pending = post("account", input);
  clearSession();
  const identity: Session = await (await pending).json();
  if (!identity.scope || identity.scope === previous || identity.account !== input.accountId) throw new Error("Unexpected account");
  return identity;
}

export interface Id { id: string }
export interface FileKey extends Id { file: string }
export interface FileInfo extends Id { name: string; kind: string; signed: boolean }
export interface Turn { order: number; name: string; state: string }
export interface Lock { kind: string; id: string; reason: string }
export interface Snapshot extends Id {
  allowSmsDelivery?: boolean; allowWhatsappDelivery?: boolean; allowPhoneAuthentication?: boolean;
  folder?: string; purgeAt?: string;
  documents: DocumentInfo[]; dependencies: Dependency[]; people: Person[]; held: Dependency[]; missing: Missing[];
  fields: FieldInfo[]; fieldTypes: FieldType[];
  notice: Notice; defaults: Notice; workflow: WorkflowInfo;
  version: string; revision: string; locks: Lock[];
  brand?: { id: string; name: string } | null;
  brands?: { id: string; name: string }[];
  brandLock?: boolean;
  owner: string; status: string; subject: string; message: string;
  rights: string[]; turns: Turn[]; completion: string; files: FileInfo[];
}
export interface EventInfo { at: string; kind: string; actor: string }
export interface History { version: string; events: EventInfo[] }

function envelope({ id }: Id) {
  return "/" + encodeURIComponent(id);
}

export function snapshot(input: Id): Promise<Snapshot> {
  return read("envelopes", envelopeHeaders(), envelope(input));
}

export function history(input: Id): Promise<History> {
  return read("envelopes", envelopeHeaders(), envelope(input) + "/history");
}

export async function download(input: FileKey): Promise<Blob> {
  const { signal } = requests;
  const response = await fetch(base() + "envelopes" + envelope(input) + "/files/" + encodeURIComponent(input.file), {
    ...options, headers: envelopeHeaders(), signal,
  });
  await check(response);
  const bytes = await response.blob();
  signal.throwIfAborted();
  return bytes;
}

/** A page as it is displayed, in 1/72 inch. The server has turned it already. */
export interface PageInfo { number: number; width: number; height: number; widths: number[] }
export interface FieldInfo extends Id, Spot {
  shown?: Box;
  label: string; source: "ordinary" | "anchor" | "imported"; query?: string;
  /** The options with the same one belong together. Their label is the name of their group. */
  groupId?: string;
  props: Properties;
}
/** What a field has beside its place. An edit gives all of it: what is left out goes back to the default. */
export interface Properties {
  required?: boolean; font?: string; size?: number; scale?: number; text?: string;
  decimal?: string; lower?: string; upper?: string; checked?: boolean; options?: Choice[];
}
/** A list's options have names. In a group those that stay have an ID and new ones a box. */
export interface Choice { id?: string; name?: string; value: string; selected: boolean; box?: Box }
export interface PropertiesEdit { op: "properties"; id: string; ownerId: string; label: string; props: Properties }
/** Where a field is and whose it is. */
export interface Spot { type: string; ownerId: string; documentId: string; page: number; box: Box }
/** The size a new field of a type gets. A scaled one keeps its shape. */
export interface FieldType { type: string; width: number; height: number; scaled: boolean }
/** Without an ID the field is a new one. */
export interface PlaceEdit extends Spot { op: "place"; id?: string }
/** A text that fields should be placed at and that no file has. */
export interface Missing extends Id { personId: string; query: string; kind: string; required: boolean }
export interface WindowInfo { pages: PageInfo[] }
export interface PageQuery extends Id { documentId: string; start: number }
export interface ImageQuery extends Id { documentId: string; page: number; width: number; revision: string }

async function part(id: Id, name: "pages" | "image", query: object, signal: AbortSignal): Promise<Response> {
  const text = new URLSearchParams(Object.entries(query).map(([k, v]) => [k, String(v)]));
  const both = AbortSignal.any([signal, requests.signal]);
  const response = await fetch(base() + "envelopes" + envelope(id) + "/" + name + "?" + text, {
    ...options, headers: envelopeHeaders(), signal: both,
  });
  await check(response);
  return response;
}

export async function pages({ id, ...query }: PageQuery, signal: AbortSignal): Promise<WindowInfo> {
  return (await part({ id }, "pages", query, signal)).json();
}

export async function image({ id, ...query }: ImageQuery, signal: AbortSignal): Promise<Blob> {
  return (await part({ id }, "image", query, signal)).blob();
}

export function account() { return current?.account; }

export type TextOp = "setBrand" | "setSubject" | "setMessage";
export type Edit = { op: TextOp; value: string }
  | { op: "notices"; value: Notice }
  | { op: "addFile"; handle: string }
  | { op: "orderFiles"; ids: string[] }
  | { op: "replaceFile"; id: string; handle: string; deleteIds: string[] }
  | { op: "removeFile"; id: string; deleteIds: string[] }
  | PersonEdit
  | PlaceEdit
  | PropertiesEdit
  | { op: "duplicate"; id: string; box: Box }
  | { op: "delete"; id: string }
  | { op: "removePerson"; id: string; deleteIds: string[]; assign: Assignment[] };
export type Kind = "signer" | "carbonCopy" | "certifiedDelivery";
export interface Address { countryCode: string; number: string }
export type Invitation = { method: "email" } | { method: "text" | "both" | "whatsapp" | "bothWhatsapp"; address: Address };
export type Verification = { method: "none" } | { method: "text" | "call"; numbers: string[] };
/** Without an accessCode the stored one stays, an empty one removes it. */
export interface PersonEdit { op: "person"; id?: string; kind: Kind; name: string; email: string; order: number; accessCode?: string; delivery?: Invitation; check?: Verification }
export interface Assignment { fieldId: string; ownerId: string }
export interface Person extends Id {
  address?: Address | null; verification?: Verification | null;
  kind: Kind; name: string; email: string; order: number;
  delivery?: Invitation["method"]; number?: string | null; check?: string | null;
  embedded: boolean; eligible: boolean; role?: string; incomplete: boolean; hasCode: boolean; locked: boolean;
}
/** Those who act together, in the order of their turns. */
export function turns(people: Person[]): Person[][] {
  const groups = new Map<number, Person[]>();
  for (const person of [...people].sort((a, b) => a.order - b.order)) {
    groups.set(person.order, [...groups.get(person.order) ?? [], person]);
  }
  return [...groups.values()];
}
/** Days. No repeat: one reminder. No warn: no warning. Without expire the server's own deadline holds. */
export interface Notice { defaults: boolean; remind: boolean; delay: number; repeat: number; expire: boolean; days: number; warn: number }
/** A time to wait as [days.]hours:minutes:seconds, or an instant. */
export interface Clock { delay?: string; at?: string }
/** The rules of an envelope, for display only. */
export interface WorkflowInfo {
  ruled?: boolean;
  phase: string;
  /** What a sent envelope waits for before anybody is invited. */
  waits: ("schedule" | "pause" | "trial")[];
  visits: { host: string; signer: string }[];
  access?: { personId: string; documentId: string }[];
  pauses: { order?: number; clock?: Clock; decided: boolean }[];
  schedule?: Clock;
  bulk?: string;
  branches: { slot: string; signer: string; when: { person: string; field: string; operator: string; value?: string }[] }[];
  due: { kind: string; at: string; person?: string }[];
}
export interface Batch { edits: Edit[] }
export interface RequestKey { requestId: string }
export interface Receipt extends Id { kind: string; revision?: string }
/** An action that ends a visit answers with the exit alone. */
export interface Saved { ref: Receipt; snapshot: Snapshot; exit?: Exit }
export interface SaveRequest extends Id, RequestKey { revision: string; batch: Batch }

export async function save(input: SaveRequest): Promise<Saved> {
  if (!current?.account) throw new Error("Missing account");
  const response = await fetch(base() + "envelopes" + envelope(input), {
    ...options, referrerPolicy: "same-origin", method: "PATCH", body: JSON.stringify(input.batch), signal: saves.signal,
    headers: { ...binding(current), "Content-Type": "application/json",
      "X-Console-CSRF": current.csrf, "X-Request-ID": input.requestId,
      "If-Match": '"' + input.revision + '"' },
  });
  await check(response);
  return response.json();
}

export async function receipt(input: RequestKey): Promise<Receipt> {
  const response = await fetch(base() + "receipts/" + encodeURIComponent(input.requestId), {
    ...options, headers: envelopeHeaders(), signal: requests.signal,
  });
  await check(response);
  return response.json();
}

export interface Stage { handle: string; name: string; expiresAt: string }
export interface UploadRequest extends RequestKey { file: File; envelopeId?: string; revision?: string }
export interface CreateRequest extends RequestKey { handle: string }

async function postDraft<T>(path: string, requestId: string, body: FormData | string, revision?: string): Promise<T> {
  if (!current?.account) throw new Error("Missing account");
  const { signal } = requests;
  const headers = new Headers(binding(current));
  headers.set("X-Console-CSRF", current.csrf);
  headers.set("X-Request-ID", requestId);
  if (typeof body === "string") headers.set("Content-Type", "application/json");
  if (revision !== undefined) headers.set("If-Match", '"' + revision + '"');
  const response = await fetch(base() + path, {
    ...options, referrerPolicy: "same-origin", method: "POST", headers, body, signal,
  });
  await check(response);
  const result = await response.json();
  signal.throwIfAborted();
  return result;
}

export function upload({ file, envelopeId, revision, requestId }: UploadRequest): Promise<Stage> {
  const data = new FormData();
  data.append("file", file);
  if (envelopeId) data.append("envelopeId", envelopeId);
  return postDraft("uploads", requestId, data, revision);
}

export function createDraft({ handle, requestId }: CreateRequest): Promise<Saved> {
  return postDraft("envelopes", requestId, JSON.stringify({ handle }));
}

/** Starts a preparation again that failed for good. Repeating it changes nothing. */
export function prepare(input: Id): Promise<Snapshot> {
  return postDraft("envelopes" + envelope(input) + "/preparation", crypto.randomUUID(), "{}");
}

export type Correction = Pick<Person, "id" | "name" | "email" | "order">;
export type Proposal = { action: "move"; folder: "recyclebin" } | { action: "restore"; folder: "inbox" | "sentitems" }
  | { action: "send" | "resend" } | { action: "correct"; changes: Correction[]; resend: boolean } | { action: "void"; reason: string };
export interface ReviewRequest extends Id { revision: string; proposal: Proposal }
export interface Delivery extends Id { order: number; method: string; subject: string; body: string; completionCopy: boolean }
/** Sent `now`, `later` with their turn, or at the `end`. */
export interface MailInfo { channel?: "mail" | "text" | "whatsapp"; members?: number; name?: string; email?: string; kind: string; when: "now" | "soon" | "later" | "end" | "maybe" }
export interface Problem { target: "envelope" | "file" | "person" | "field" | "text"; path: string; message: string }
/** What an action would do. Without a token it can't be confirmed. */
export interface Review {
  token?: string; delivery: Delivery[]; mail: MailInfo[]; warnings: string[]; errors: Problem[];
  deadlines: { kind: string; at: string; person?: string }[];
  /** What a send stores, by the account's settings of that moment. */
  notice?: Notice;
}

/** Changes nothing on the server. */
export function review({ id, revision, proposal }: ReviewRequest): Promise<Review> {
  return postDraft("envelopes" + envelope({ id }) + "/review", crypto.randomUUID(), JSON.stringify(proposal), revision);
}

export type Outcome = "save" | "cancel" | "error";
/** Without a redirect the visitor stays here. */
export interface Exit { redirect?: string }

/** `activity` stays where it is and keeps the visit open. */
export function step(direction: "forward" | "back" | "activity"): Promise<Session> {
  return postDraft("step", crypto.randomUUID(), JSON.stringify({ direction }));
}

/** Ends the visit without an action. */
export function finish(outcome: Outcome): Promise<Exit> {
  return postDraft("finish", crypto.randomUUID(), JSON.stringify({ outcome }));
}

/** Where a visit that is over leads. */
export async function exit(): Promise<Exit> {
  const response = await fetch(base() + "exit", options);
  await check(response);
  return response.json();
}

/** All warnings of the review have to be acknowledged. */
export interface Confirmation { proposal: Proposal; token: string; acknowledged: string[] }
export interface ActionRequest extends Id, RequestKey { revision: string; action: Proposal["action"]; confirmation: Confirmation }

/** With the same request ID it is done once at most. */
export function confirm({ id, revision, requestId, action, confirmation }: ActionRequest): Promise<Saved> {
  return postDraft("envelopes" + envelope({ id }) + "/actions/" + action, requestId, JSON.stringify(confirmation), revision);
}

/** A field that goes with its document or its holder, the parent. */
export interface Dependency extends Id { parent: string; source: string; protected: boolean }
export function affected(id: string, rows: Dependency[]): string[] {
  return rows.filter(row => row.parent === id).map(row => row.id);
}

export interface DocumentInfo {
  source?: string;
  id: string;
  name: string;
  revision: string;
  state: "waiting" | "ready" | "failed";
  pages: number;
  error?: string;
  remedy?: "retry" | "replace";
}

export function canReview(documents: DocumentInfo[]): boolean {
  return documents.length > 0 && documents.every(d => d.state === "ready" && d.pages > 0);
}

export interface Brand {
  id: string; name: string; colors: Record<string, string>; logos: string[];
  signing: boolean; sending: boolean; revision: string;
}

export async function brandRequest(path = "", method = "GET", revision?: string, body?: File | string) {
  const response = await settingsRequest("brands", "brands" + path, method, revision, body);
  await check(response);
  return response;
}

export interface Desktop {
  keys: { id: string; name: string }[]; admin: boolean; callbacks: string[]; scope: string;
}

export async function desktop(): Promise<Desktop> {
  const response = await settingsRequest("desktop", "desktop");
  await check(response);
  return response.json();
}

interface Credential { id: string; created: string }
export interface IntegrationKey {
  id: string; name: string; redirectUris: string[]; scopes: string[]; created: string; disabled: boolean;
  /** Made by the server operator. It can't be changed here. */
  operator: boolean; secrets: Credential[]; rsa: Credential[];
}

/** Throws the status with the server's `reason` and `detail` when it refuses. */
export async function keyRequest(path = "", method = "GET", body?: object) {
  const response = await settingsRequest("keys", "keys" + path, method, undefined, body && JSON.stringify(body));
  if (response.ok) return response;
  const { errorCode, reason, detail } = await response.json().catch(() => ({}));
  if (response.status === 401 || errorCode === "USER_LACKS_PERMISSIONS") throw new LostSession(String(response.status));
  throw { status: response.status, reason, detail };
}

type Level = "sending" | "all";
export interface HostedRow { id: string; name: string; envelopes: number; users: number; suspended: Level | null }
export interface HostedAccount {
  id: string; name: string; created: string;
  suspension: { level: Level; reason: string; since: string } | null;
  /** `own` is null where the server's default holds. Without a default there is no limit. */
  limits: { field: string; own: number | "unlimited" | null; default: number | null }[];
  usage: { envelopesThisMonth: number; recipientsToday: number; envelopes: number; recipients: number; users: number; storedBytes: number };
}

/** Throws the status with the server's `reason` when it refuses. */
export async function operatorRequest(path: string, method = "GET", body?: object) {
  const response = await settingsRequest("operator", "operator/accounts" + path, method, undefined, body && JSON.stringify(body));
  if (response.ok) return response.json();
  const answer = await response.json().catch(() => ({}));
  if (!answer.reason && [401, 403].includes(response.status)) throw new LostSession(String(response.status));
  throw { status: response.status, reason: answer.reason };
}

export async function settingsRequest(right: "brands" | "members" | "desktop" | "keys" | "operator", path: string, method = "GET",
  revision?: string, body?: File | string) {
  if (!current?.rights.includes(right) || current.visit) throw new LostSession();
  // An operator may belong to no account.
  const headers = new Headers(right === "operator" ? binding(current) : envelopeHeaders());
  if (revision) headers.set("If-Match", JSON.stringify(revision));
  if (method !== "GET") {
    headers.set("X-Console-CSRF", current.csrf);
    headers.set("X-Request-ID", crypto.randomUUID());
    if (typeof body === "string") headers.set("Content-Type", "application/json");
  }
  return fetch(base() + path, { ...options, referrerPolicy: "same-origin", headers, method, body, signal: requests.signal });
}
