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
}

export interface Listing {
  rows: Summary[];
}

let current: Session | undefined;
let requests = new AbortController();
const options = { cache: "no-store", mode: "same-origin", redirect: "error" } as const;

export function clearSession() {
  current = undefined;
  requests.abort();
  requests = new AbortController();
}

async function read<T>(name: "session" | "envelopes", headers?: HeadersInit): Promise<T> {
  const response = await fetch(`/console/api/${name}`, {
    ...options, headers, signal: requests.signal,
  });
  if (!response.ok) throw new Error(String(response.status));
  return response.json();
}

export async function session(): Promise<Session> {
  clearSession();
  const { signal } = requests;
  const identity = await read<Session>("session");
  signal.throwIfAborted();
  current = identity;
  return identity;
}

function binding(identity: Session) {
  const headers: Record<string, string> = { "X-Console-Scope": identity.scope };
  if (identity.account) headers["X-Console-Account"] = identity.account;
  return headers;
}

export async function browse(): Promise<Listing> {
  if (!current?.account || !current.rights.includes("list")) throw new Error("Missing account");
  return read<Listing>("envelopes", binding(current));
}

async function post(name: "logout" | "account", body: object) {
  if (!current) throw new Error("Missing session");
  const response = await fetch(`/console/api/${name}`, {
    ...options, method: "POST", body: JSON.stringify(body),
    headers: { ...binding(current), "Content-Type": "application/json", "X-Console-CSRF": current.csrf },
  });
  if (!response.ok) throw new Error(String(response.status));
  return response;
}

export async function logout(): Promise<void> {
  await post("logout", {});
}

export interface AccountChoice { accountId: string }

export async function switchAccount(input: AccountChoice): Promise<Session> {
  const pending = post("account", input);
  clearSession();
  const { signal } = requests;
  const identity: Session = await (await pending).json();
  signal.throwIfAborted();
  if (identity.account !== input.accountId) throw new Error("Unexpected account");
  current = identity;
  return identity;
}
