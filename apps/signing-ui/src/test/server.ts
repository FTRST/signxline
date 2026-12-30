// What the tests share: a server that answers from a list, and the app opened at an address.

import { afterEach, beforeEach, vi } from "vitest";
import { createApp, h, type App, type Component } from "vue";

import type { State } from "../api.ts";

/** No answer is a lost connection. */
type Reply = { status?: number; body?: unknown; headers?: HeadersInit } | "offline";
export type Answer = Reply | Promise<Reply>;

export interface Call {
  method: string;
  path: string;
  headers: Headers;
  body: unknown;
}

export const ID = "0198f0a2-0000-7000-8000-000000000001";
export const SESSION = `/signing/api/sessions/${ID}`;

export const sender = { name: "Ana Ruiz", email: "ana@example.test", company: "Example Homes" };
export const envelope = {
  subject: "The lease",
  message: "Please read it.",
  documents: [{ id: 1, name: "lease.pdf" }],
};

export function at(step: State["step"], more: Partial<State> = {}): State {
  return { step, idleSeconds: 1200, sender, envelope, ...more };
}

export const opened = (state: State): Reply => ({ status: 201, body: { id: ID, state } });
export const refused = (status: number, error: string, more = {}): Reply => ({
  status,
  body: { error, ...more },
});

const apps: App[] = [];

/** Tabs of one browser: what one posts reaches the others at once. */
class Channel {
  static open = new Set<Channel>();
  name: string;
  onmessage?: (event: { data: unknown }) => void;
  constructor(name: string) {
    this.name = name;
    Channel.open.add(this);
  }
  postMessage(data: unknown) {
    for (const other of Channel.open) {
      if (other !== this && other.name === this.name) {
        other.onmessage?.({ data: structuredClone(data) });
      }
    }
  }
  close() {
    Channel.open.delete(this);
  }
}

beforeEach(() => {
  vi.stubGlobal("BroadcastChannel", Channel);
});

afterEach(() => {
  apps.splice(0).forEach((app) => app.unmount());
  Channel.open.clear();
  document.body.innerHTML = "";
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

/** Answers the requests in this order, or as the function says, and keeps them. One too
 *  many fails. */
export function serve(...answers: Answer[] | [(call: Call) => Answer]): Call[] {
  const calls: Call[] = [];
  vi.stubGlobal("fetch", async (path: string, init: RequestInit = {}) => {
    const headers = new Headers(init.headers);
    const text = typeof init.body === "string" ? JSON.parse(init.body) : init.body;
    const call = { method: init.method ?? "GET", path, headers, body: text };
    calls.push(call);
    const [first] = answers;
    const answer = await (typeof first === "function" ? first(call) : (answers.shift() as Answer));
    if (answer === undefined) {
      throw new Error(`no answer for ${init.method} ${path}`);
    }
    if (answer === "offline") {
      throw new TypeError("Failed to fetch");
    }
    const { status = 200, body, headers: responseHeaders } = answer;
    return new Response(body === undefined ? null : JSON.stringify(body), { status, headers: responseHeaders });
  });
  return calls;
}

/** The address bar, and where the page is sent. */
export function visit(path: string) {
  const { happyDOM } = window as unknown as { happyDOM: { setURL(url: string): void } };
  happyDOM.setURL(`https://sign.example${path}`);
  return vi.spyOn(window.location, "replace").mockImplementation(() => {});
}

/** The app is one page with one session: each test has a new one. */
export async function fresh() {
  vi.resetModules();
  return { api: await import("../api.ts"), session: await import("../session.ts") };
}

export function mount(component: Component, props: Record<string, unknown> = {}): HTMLElement {
  const place = document.createElement("div");
  document.body.append(place);
  const app = createApp({ render: () => h(component, props) });
  apps.push(app);
  app.mount(place);
  return place;
}

/** Opens the app at `path`, with a server that gives these answers. */
export async function openApp(path: string, ...answers: Parameters<typeof serve>) {
  const replace = visit(path);
  const calls = serve(...answers);
  const { session } = await fresh();
  const place = mount((await import("../App.vue")).default);
  await settle();
  return { place, calls, replace, ...session.useSession() };
}

/** Lets the answers that are there come in and the page be drawn. */
export async function settle() {
  for (let i = 0; i < 30; i++) {
    await Promise.resolve();
  }
}

/** An answer that comes when the test says so. */
export function held() {
  let give = (_: Reply) => {};
  const answer = new Promise<Reply>((resolve) => (give = resolve));
  return {
    answer,
    give(it: Reply) {
      give(it);
      return settle();
    },
  };
}

export function press(place: ParentNode, name: string) {
  const buttons = [...place.querySelectorAll("button")];
  const button = buttons.find((button) => button.textContent?.trim() === name);
  if (!button) {
    throw new Error(`no button "${name}" among ${buttons.map((b) => b.textContent).join(", ")}`);
  }
  button.focus();
  button.click();
  return settle();
}

export function fill(field: HTMLInputElement | HTMLTextAreaElement, value: string) {
  field.value = value;
  field.dispatchEvent(new Event("input"));
  return settle();
}

export function field(id: string, kind = "text", x = 20): import("../api.ts").Field {
  return {
    id, kind, label: id, required: true, locked: false,
    places: [{ document: 7, page: 1, x, y: 100, width: 120, height: 20 }],
  };
}

export function pages(fields = [field("Town")], count = 1): import("../api.ts").Content {
  return {
    revision: "r1", fields, adopted: {},
    documents: [{
      id: 7, name: "lease.pdf",
      pages: Array.from({ length: count }, () => ({ width: 780, height: 1000, hasText: true })),
    }],
    values: Object.fromEntries(fields.map(({ id }) => [id, { value: null, seq: 4 }])),
  };
}
