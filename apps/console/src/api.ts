export interface MembershipInfo { id: string; name: string; role: string }

export interface Session {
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
let requests = new AbortController();
const options = { cache: "no-store", mode: "same-origin", redirect: "error" } as const;

export function clearSession() {
  current = undefined;
  cancelReads();
}

function cancelReads() {
  requests.abort();
  requests = new AbortController();
}

export class LostSession extends Error {}

async function read<T>(name: "session" | "folders" | "envelopes", headers?: HeadersInit, query = ""): Promise<T> {
  const response = await fetch(`/console/api/${name}${query}`, {
    ...options, headers, signal: requests.signal,
  });
  if (!response.ok && response.status === 401) throw new LostSession("401");
  if (!response.ok && response.status === 403) {
    const details = await response.json();
    if (details.errorCode === "USER_LACKS_PERMISSIONS") throw new LostSession("403");
  }
  if (!response.ok) throw new Error(String(response.status));
  return response.json();
}

export function accept(identity: Session) { current = identity; }

export async function session(): Promise<Session> {
  clearSession();
  const { signal } = requests;
  const identity = await read<Session>("session");
  signal.throwIfAborted();
  return identity;
}

function binding(identity: Session) {
  const headers: Record<string, string> = { "X-Console-Scope": identity.scope };
  if (identity.account) headers["X-Console-Account"] = identity.account;
  return headers;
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
  const response = await fetch(`/console/api/${name}`, {
    ...options, referrerPolicy: "same-origin", method: "POST", body: JSON.stringify(body),
    headers: { ...binding(current), "Content-Type": "application/json", "X-Console-CSRF": current.csrf },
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
  revision: string; locks: Lock[];
  owner: string; status: string; subject: string; message: string;
  rights: string[]; turns: Turn[]; completion: string; files: FileInfo[];
}
export interface EventInfo { at: string; kind: string; actor: string }
export interface History { events: EventInfo[] }

function envelope({ id }: Id) {
  return "/" + encodeURIComponent(id);
}

export function snapshot(input: Id): Promise<Snapshot> {
  return read("envelopes", listHeaders(), envelope(input));
}

export function history(input: Id): Promise<History> {
  return read("envelopes", listHeaders(), envelope(input) + "/history");
}

export async function download(input: FileKey): Promise<Blob> {
  const { signal } = requests;
  const response = await fetch("/console/api/envelopes" + envelope(input) + "/files/" + encodeURIComponent(input.file), {
    ...options, headers: listHeaders(), signal,
  });
  if (!response.ok) throw new Error(String(response.status));
  const bytes = await response.blob();
  signal.throwIfAborted();
  return bytes;
}
