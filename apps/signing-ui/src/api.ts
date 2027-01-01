// The calls to the signing API (`crates/signxline-signing`). They belong to one session,
// with a bearer secret as well as a cookie for framed views.

import { ref } from "vue";

export type Step =
  // The server's.
  | "waiting"
  | "held"
  | "host_presence"
  | "guest_identity"
  | "returned"
  | "access_code"
  | "phone"
  | "phone_code"
  | "locked"
  | "disclosure"
  | "overview"
  | "fields"
  | "read_only"
  | "done"
  | "declined"
  | "voided"
  // The page's own.
  | "opening"
  | "checking"
  | "leaving"
  | "over"
  | "later"
  | "problem";

/** Why nothing could be opened. */
export type Problem =
  | "unavailable"
  | "link"
  | "view"
  | "cookies"
  | "no_session"
  | "offline"
  | "too_many"
  | "fault";

export interface Sender {
  name: string;
  email: string;
  company: string;
}

export interface Document {
  id: number;
  name: string;
  pages?: number;
  /** The numbers of the pages that are pictures only. */
  withoutText?: number[];
}

export interface Envelope {
  subject: string;
  message: string;
  documents: Document[];
}

/** A guest signs in person on the device of a host. */
export interface InPerson {
  hostName: string;
  guestName: string;
  guestEmail?: string;
}

export type Way = "text" | "call";
export type PhoneRequest = { index: number; way: Way } | { code: string };
export interface Challenge {
  step: string;
  numbers?: string[];
  calls?: boolean;
  refused?: boolean;
  unavailable?: boolean;
  senderName?: string;
  index?: number;
  way?: Way;
  retryAt?: string;
  retrySeconds?: number;
  lockSeconds?: number;
  expiresAt?: string;
}

export interface State extends Challenge {
  abuseUrl?: string;
  brand?: import("./brand.ts").Brand;
  timeoutPage?: string;
  step: Step;
  problem?: Problem;
  /** Where a page opened by a view goes: this step is its last. */
  redirect?: string;
  lockedUntil?: string;
  idleSeconds?: number;
  sender?: Sender;
  envelope?: Envelope;
  inPerson?: InPerson;
}

export interface Disclosure {
  language: string;
  company: string;
  text: string;
  hash: string;
}

export type Value = string | boolean | { adopted: string };

export interface Place {
  document: number;
  page: number;
  x: number;
  y: number;
  width: number;
  height: number;
  /** The ID of a radio button, the value to send. */
  option?: string;
  /** What the radio button is called. */
  text?: string;
}

export interface Field {
  /** A signed text as it is in the PDF: its lines and its size in points. */
  lines?: string[];
  size?: number;
  id: string;
  kind: string;
  places: Place[];
  label: string;
  required: boolean;
  locked: boolean;
  options?: string[] | { text: string; value: string }[];
  maxLength?: number;
  locale?: string;
  numerical?: { min: string; max: string; currency: string; locale: string | null };
}

export interface Content {
  revision: string;
  documents: {
    id: number;
    name: string;
    pages: { width: number; height: number; hasText: boolean }[];
    /** A document made from HTML: it can be shown as text that fits the screen. */
    reflow?: ReflowSettings;
  }[];
  fields: Field[];
  values: Record<string, { value: Value | null; seq: number }>;
  adopted: { signature?: string; initials?: string };
}

/** How the sender wants a document's text view shown. */
export interface ReflowSettings {
  /** Wider screens open the pages; none means every screen opens the text. */
  maxScreenWidth: number | null;
  /** Whether the signer may switch between the text and the pages. */
  toggle: boolean;
  headerLabel: string | null;
}

export type Inline =
  | { text: string; marks?: ("bold" | "italic" | "underline")[] }
  | { break: true }
  /** A field of this signer, by the ID that `fields` carries; for one radio of a group, its `option`. */
  | { field: string; option?: string }
  /** A field that someone else fills: only its kind. */
  | { other: string };

export interface Block {
  type: string;
  level?: number;
  align?: string;
  start?: number;
  style?: string;
  /** How many columns a cell spans, when more than one. */
  colspan?: number;
  /** How many rows a cell spans, when more than one. */
  rowspan?: number;
  /** A picture (#116): its number in the document, fetched by `reflowImage`. */
  ref?: number;
  /** A picture's size in CSS pixels, before it is made to fit the screen. */
  width?: number;
  height?: number;
  /** What a picture shows; empty for one that only decorates. */
  alt?: string;
  content?: (Block | Inline)[];
}

export interface Reflow extends ReflowSettings {
  blocks: Block[];
  /** The language of the text, a BCP 47 tag; it can differ from the page's. */
  language?: string;
}

/**
 * A call that failed. `code` is the server's, or `offline` without an answer, or `fault`
 * for an answer that says nothing more. It never quotes the request: that may hold the
 * token, a code or a value.
 */
export class ApiError extends Error {
  // The constructor assigns every field. Type-only declarations keep the
  // compiler from bundling a second implementation of property definition.
  declare code: string;
  declare redirect?: string;
  /** With `missing_values`: which. */
  declare fields?: string[];
  /** With `behind`: the number of the save that was faster. */
  declare seq?: number;

  constructor(code: string, more: { redirect?: string; fields?: string[]; seq?: number } = {}) {
    super(code);
    this.name = "ApiError";
    this.code = code;
    this.redirect = more.redirect;
    this.fields = more.fields;
    this.seq = more.seq;
  }
}

/**
 * The last request that renewed the session, here or in another tab. The server started its
 * idle time anew somewhere between the two moments.
 */
export const answered = ref({ sent: 0, received: 0 });
/** The other tabs of this session. */
let others: BroadcastChannel | undefined;

const SESSIONS = "/signing/api/sessions";
const HANDOFF = "/handoff";
/** Enough for a signature of 1 MiB on a slow phone. */
const PATIENCE = 60_000;

let session = SESSIONS;
let secret: string | undefined;

export function forgetSecret() {
  if (!secret) return;
  secret = undefined;
  try {
    sessionStorage.removeItem(session);
  } catch {
    // Storage can be blocked in a frame.
  }
}

function headersFor(url: string) {
  const headers: Record<string, string> = { "x-signxline-signing": "1" };
  if (secret && (url === session || url.startsWith(session + "/"))) {
    headers.authorization = `Bearer ${secret}`;
  }
  return headers;
}

/** Only frames need to fetch images with a header. */
export function fetchImage(url: string, signal: AbortSignal): Promise<Blob> | undefined {
  if (!secret) return;
  return fetch(url, { headers: headersFor(url), signal, redirect: "error" }).then(async answer => {
    if (!answer.ok) {
      const problem = await answer.json();
      throw new ApiError(problem.error, problem);
    }
    return answer.blob();
  });
}

function renewed(times: { sent: number; received: number }) {
  answered.value = {
    sent: Math.max(answered.value.sent, times.sent),
    received: Math.max(answered.value.received, times.received),
  };
}

/** From here on, the calls are for the session `id`. */
function use(id: string, opened?: { secret?: string }) {
  session = `${SESSIONS}/${encodeURIComponent(id)}`;
  secret = opened?.secret;
  try {
    if (!opened) secret = sessionStorage.getItem(session) ?? undefined;
    else if (secret) sessionStorage.setItem(session, secret);
  } catch {
    // The current page can still use the secret in memory.
  }
  others?.close();
  others = undefined;
  // Safari before 15.4 has none. Its tabs then each know of their own requests only.
  if (typeof BroadcastChannel !== "undefined") {
    others = new BroadcastChannel(session);
    others.onmessage = ({ data }) => renewed(data);
  }
}

export function imageLoaded() {
  const original = session;
  const sent = Date.now();
  return () => {
    if (original === session) tell(sent);
  };
}

function tell(sent: number) {
  const times = { sent, received: Date.now() };
  renewed(times);
  others?.postMessage(times);
}

/** By these errors the server refused the session itself, not what was asked of it. */
const NOT_RENEWED = ["session_over", "no_cookie", "unknown_link", "unavailable"];

async function request(method: string, url: string, body?: unknown): Promise<any> {
  const headers = headersFor(url);
  const image = body instanceof Blob;
  if (body !== undefined) {
    headers["content-type"] = image ? body.type : "application/json";
  }
  const stop = new AbortController();
  const timer = setTimeout(() => stop.abort(), PATIENCE);
  const sent = Date.now();
  const original = session;
  let status: number;
  let text: string;
  try {
    const answer = await fetch(url, {
      method,
      headers,
      body: image || body === undefined ? (body as Blob | undefined) : JSON.stringify(body),
      signal: stop.signal,
    });
    status = answer.status;
    text = await answer.text();
  } catch {
    throw new ApiError("offline");
  } finally {
    clearTimeout(timer);
  }
  const good = status >= 200 && status < 300;
  let given: any;
  try {
    given = JSON.parse(text);
  } catch {
    // Left empty.
  }
  const code = typeof given?.error === "string" ? given.error : "fault";
  if (url === SESSIONS || url.endsWith(HANDOFF)) {
    if (good && given?.id) {
      // The host's is over when the guest's begins.
      forgetSecret();
      use(given.id, given);
      delete given.secret;
      tell(sent);
    }
  } else if (original === session && (good || !["fault", ...NOT_RENEWED].includes(code))) {
    tell(sent);
  }
  if (method === "PUT" && good && status !== 204) {
    throw new ApiError("fault");
  }
  if (good && (given || status === 204)) {
    return given;
  }
  throw new ApiError(code, given);
}

const get = (path: string) => request("GET", session + path);
const post = (path: string, body?: unknown) => request("POST", session + path, body);

/**
 * Uses the token of a link or view. The answer has no `id` if there is no session: then
 * either nothing is left to do, or the page goes to `redirect`.
 */
export function open(
  kind: "link" | "view",
  token: string,
): Promise<{ id?: string; state?: State; redirect?: string }> {
  return request("POST", SESSIONS, { kind, token });
}

/** Goes on with the session `id`, after a reload. */
export function resume(id: string): Promise<State> {
  use(id);
  return getState();
}

export const getState = (): Promise<State> => get("");
export const phone = (body: PhoneRequest): Promise<State> => post("code" in body ? "/phone-code" : "/phone", body);
export const sendCode = (code: string): Promise<State> => post("/access-code", { code });
export const disclosure = (): Promise<Disclosure> => get("/disclosure");
export const accept = (hash: string): Promise<State> => post("/disclosure", { hash });
export const goOn = (): Promise<State> => post("/continue");
export const content = (): Promise<Content> => get("/content");

export const saveValue = (id: string, seq: number, value: Value | null): Promise<void> =>
  request("PUT", `${session}/values/${encodeURIComponent(id)}`, { seq, value });

/** Returns the ID of the adoption. */
export async function putSignature(
  which: "signature" | "initials",
  png: Blob,
  method: "drawn" | "typed" | "uploaded",
  font?: string,
): Promise<string> {
  const query = new URLSearchParams(font ? { method, font } : { method });
  return (await post(`/signatures/${which}?${query}`, png)).id;
}

export const finish = (revision: string, values: Record<string, Value | null>): Promise<State> =>
  post("/finish", { revision, values });
/** The device goes to the guest: from here on, the calls are for their session. */
export const handOver = (): Promise<{ id: string; state: State }> => post(HANDOFF);
export const confirmGuest = (): Promise<State> => post("/confirm");
export const later = (): Promise<State> => post("/later");
export const decline = (reason: string): Promise<State> => post("/decline", { reason });

/** A document's text view. It fails if the document has none for this signer. */
export const reflowTree = (document: number): Promise<{ reflow: Reflow }> =>
  get(`/documents/${document}/reflow`);

/** Picture `n` of a document's text view. */
export const reflowImage = (document: number, n: number) =>
  session + `/documents/${document}/reflow/images/${n}`;

function pagePath(document: number, page: number) {
  return `/documents/${document}/pages/${page}`;
}

export const pageText = (document: number, page: number): Promise<{ text: string }> =>
  get(pagePath(document, page) + "/text");

export const pageImage = (document: number, page: number, width: number) =>
  session + pagePath(document, page) + `/image?width=${width}`;

export const signatureImage = (id: string) => session + "/signatures/" + encodeURIComponent(id);
export const logoUrl = () => session + "/logo";
