export interface Session {
  scope: string;
  account?: string;
  name?: string;
  csrf: string;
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

async function read<T>(name: "session" | "envelopes", headers?: HeadersInit): Promise<T> {
  const response = await fetch(`/console/api/${name}`, {
    cache: "no-store", mode: "same-origin", redirect: "error", headers,
  });
  if (!response.ok) throw new Error(String(response.status));
  return response.json();
}

export async function session(): Promise<Session> {
  current = undefined;
  current = await read<Session>("session");
  return current;
}

export async function browse(): Promise<Listing> {
  if (!current?.account) throw new Error("Missing account");
  return read<Listing>("envelopes", {
    "X-Console-Account": current.account,
    "X-Console-Scope": current.scope,
  });
}
