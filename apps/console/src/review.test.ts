import { createApp, h, nextTick } from "vue";
import { expect, it, vi } from "vitest";
import * as api from "./api";
import Draft from "./Draft.vue";
import { keep, track, work } from "./queue";

const none = { defaults: true, remind: false, delay: 0, repeat: 0, expire: false, days: 0, warn: 0 };
const person = (id: string, name: string, more = {}) => ({ id, kind: "signer", name, email: `${name}@example.test`, order: 1,
  embedded: false, eligible: true, incomplete: false, hasCode: false, locked: false, ...more });
const base = {
  id: "a", version: "1", revision: "1", rights: ["save", "send", "people", "messages", "files", "delete"], subject: "Lease", message: "", status: "created",
  locks: [], dependencies: [], held: [], missing: [{ id: "t", personId: "2", query: "Sign", kind: "signHere", required: true }],
  fieldTypes: [], notice: none, defaults: none,
  people: [person("1", "Mina", { embedded: true, hasCode: true }), person("2", "Jo")],
  documents: [{ id: "1", name: "lease.pdf", revision: "1", state: "waiting", pages: 0 }],
  fields: [{ id: "f", type: "text", ownerId: "2", documentId: "1", page: 1, label: "text", source: "ordinary", box: { x: 1, y: 1, width: 9, height: 9 }, props: {} }],
  workflow: { phase: "draft", waits: [], visits: [], pauses: [], branches: [], due: [] },
} as unknown as api.Snapshot;
const ready = { ...base, documents: [{ ...base.documents[0], state: "ready" as const, pages: 1 }] };
const full: api.Review = {
  token: "secret", errors: [], warnings: ["overlap:f"], deadlines: [{ kind: "expire", at: "2027-05-01T10:00:00Z" }, { kind: "reminder", person: "Jo", at: "2027-04-01T10:00:00Z" }],
  delivery: [
    { id: "1", order: 1, method: "application", subject: "Lease", body: "", completionCopy: false },
    { id: "3", order: 2, method: "copy", subject: "Copy subject", body: "Copy message", completionCopy: true },
    { id: "2", order: 1, method: "mail", subject: "Private", body: "Two\nlines", completionCopy: true },
  ],
  mail: [{ name: "Team", members: 2, kind: "invitation", when: "later" }, { kind: "invitation", when: "maybe" }, { kind: "invitation", when: "soon", name: "Host" }, { name: "Jo", email: "jo@example.test", kind: "invitation", when: "now" },
    { name: "Jo", channel: "text", email: "••••12", kind: "invitation", when: "now" }, { name: "Pat", email: "pat@example.test", kind: "completed", when: "end" }],
};

async function open(start: api.Snapshot, answers: (Response | object)[]) {
  const asked: [string, RequestInit][] = [];
  vi.stubGlobal("fetch", vi.fn(async (url: string, init: RequestInit) => {
    if (url.includes("/pages")) return Response.json({ pages: [] });
    asked.push([url, init]);
    const next = await answers.shift();
    if (!next) throw new Error("Unexpected request " + url);
    return next instanceof Response ? next : Response.json(next);
  }));
  api.accept({ account: "42", scope: "one", csrf: "token", rights: ["list"] } as unknown as api.Session);
  keep("one", 60000);
  track(start);
  const root = document.createElement("div");
  document.body.append(root);
  const unavailable = vi.fn();
  const stale = vi.fn();
  const sent = vi.fn();
  const app = createApp({ render: () => work("a") && h(Draft, { work: work("a")!, onStale: stale, onSent: sent, onUnavailable: unavailable }) });
  app.mount(root);
  const press = async (text: string) => {
    [...root.querySelectorAll("button")].find(b => b.textContent!.trim() === text)!.click();
    await nextTick();
  };
  const close = () => { app.unmount(); root.remove(); keep(); api.clearSession(); vi.unstubAllGlobals(); };
  return { root, asked, press, stale, sent, unavailable, close };
}
const shown = (root: HTMLElement) => (root.querySelector("section") as HTMLElement).textContent!;

it("review waits for the files, then shows who is told what and when", async () => {
  const { root, asked, press, close } = await open(base, [{ ...full,
    // The account's defaults have changed since the draft was loaded.
    notice: { defaults: true, remind: true, delay: 2, repeat: 3, expire: false, days: 30, warn: 5 } }]);
  try {
    await press("Review before sending");
    await vi.waitFor(() => expect(shown(root)).toContain("being prepared"));
    expect(asked).toEqual([]);
    track(ready);
    await vi.waitFor(() => expect(shown(root)).toContain("can be sent as shown"));
    const [[url, request]] = asked;
    expect([url, request.method, request.body, new Headers(request.headers).get("If-Match")])
      .toEqual(["/console/api/envelopes/a/review", "POST", '{"action":"send"}', '"1"']);
    const text = shown(root);
    for (const part of ["Your own application has to open", "Has to enter an access code", "Private", "Two\nlines", "Copy subject", "Copy message", "Within a few minutes", "Only if the rule", "lease.pdf · 1 page",
      "Text · Jo · Page 1: This field overlaps", "Invitation by mail: Jo", "Invitation by text: Jo", "••••12", "Invitation by mail: Team (2 members)", "Completed files by mail: Pat", "Expires:", "Reminder · Jo", "1 field", "First reminder after 2 days, then every 3 days."]) expect(text).toContain(part);
    expect(text).not.toContain("secret");
    // The editor can't change what is under review.
    expect((root.querySelector("form")!.closest("div[style]") as HTMLElement).style.display).toBe("none");
    // Somebody else's change ends it.
    track({ ...ready, revision: "2" });
    await vi.waitFor(() => expect(shown(root)).toContain("has changed since"));
    expect(shown(root)).not.toContain("can be sent");
  } finally { close(); }
});

it("review names each error, leads to it and offers no confirmation", async () => {
  const errors: api.Problem[] = [
    { target: "envelope", path: "Order ID", message: "requiredCustomField" },
    { target: "person", path: "2", message: "role" }, { target: "text", path: "t", message: "missing" },
    { target: "field", path: "f", message: "clipped" }, { target: "envelope", path: "", message: "NEW_CODE" },
  ];
  const { root, press, close } = await open(ready, [{ ...full, token: undefined, delivery: [], mail: [], warnings: [], deadlines: [], errors }]);
  try {
    await press("Review before sending");
    await vi.waitFor(() => expect(shown(root)).toContain("put right first"));
    const text = shown(root);
    for (const part of ["Jo has a role without a name", "“Sign” may be the missing text", "Text · Jo · Page 1 The text doesn't fit", "refused it: NEW_CODE", "Order ID", "application or an administrator"]) {
      expect(text).toContain(part);
    }
    expect(text).not.toContain("can be sent");
    (root.querySelector('[aria-label="Show: Jo"]') as HTMLElement).click();
    await vi.waitFor(() => expect(document.activeElement?.id).toBe("person-2"));
    expect(root.textContent).not.toContain("Nothing has been sent.");
  } finally { close(); }
});

it("review tells a change by others from a busy server", async () => {
  const busy = new Response(null, { status: 503 });
  const stale = Response.json({ errorCode: "REVISION_CHANGED" }, { status: 412 });
  const page = await open(ready, [busy, stale, full]);
  try {
    await page.press("Review before sending");
    await vi.waitFor(() => expect(shown(page.root)).toContain("busy"));
    expect(page.stale).not.toHaveBeenCalled();
    await page.press("Review again");
    await vi.waitFor(() => expect(shown(page.root)).toContain("has changed since"));
    expect(page.stale).toHaveBeenCalledOnce();
    await page.press("Review again");
    await vi.waitFor(() => expect(shown(page.root)).toContain("can be sent as shown"));
  } finally { page.close(); }
});

const button = (root: HTMLElement, text: string) => [...root.querySelectorAll("button")].find(b => b.textContent!.trim() === text)!;
const after = { ...ready, status: "sent", rights: [], revision: "2" };
const missing = () => Response.json({ errorCode: "RESOURCE_NOT_FOUND" }, { status: 404 });

it("schedule names the time and the pause, and wants every warning seen", async () => {
  const planned = { ...ready, workflow: { ...ready.workflow, pauses: [{ decided: false }], schedule: { at: "2027-05-01T10:00:00Z" } } };
  const due = [{ kind: "send", at: "2027-05-01T10:00:00Z" }];
  const page = await open(planned, [{ ...full, deadlines: due }, { ref: { id: "a", kind: "envelope" }, snapshot: after }]);
  try {
    await page.press("Review before sending");
    await vi.waitFor(() => expect(shown(page.root)).toContain("can be sent as shown"));
    const text = shown(page.root);
    expect(text).toMatch(/Nobody is invited before .*2027.* UTC\. The pause has to be ended as well\./);
    expect(button(page.root, "Send now")).toBeUndefined();
    const plan = button(page.root, "Schedule delivery");
    expect(plan.disabled).toBe(true);
    (page.root.querySelector('input[type="checkbox"]') as HTMLInputElement).click();
    await nextTick();
    expect(plan.disabled).toBe(false);
    plan.click();
    plan.click();
    await vi.waitFor(() => expect(page.sent).toHaveBeenCalledWith(after));
    const [, [url, request]] = page.asked;
    expect(url).toBe("/console/api/envelopes/a/actions/send");
    expect(JSON.parse(request.body as string)).toEqual({ proposal: { action: "send" }, token: "secret", acknowledged: ["overlap:f"] });
    expect(page.asked).toHaveLength(2);
    expect(work("a")!.action).toBeUndefined();
  } finally { page.close(); }
});

it("send never repeats itself when no answer comes", async () => {
  const lost = () => new Response(null, { status: 502 });
  const clean = { ...full, warnings: [] };
  const page = await open(ready, [clean, lost(), missing(), missing(), lost(), { id: "a", kind: "envelope" }, after]);
  try {
    await page.press("Review before sending");
    await vi.waitFor(() => expect(button(page.root, "Send now")?.disabled).toBe(false));
    await page.press("Send now");
    await vi.waitFor(() => expect(shown(page.root)).toContain("may or may not have been sent"));
    expect(page.asked).toHaveLength(3);
    expect(button(page.root, "Back to editing").disabled).toBe(true);
    // Only the person repeats it, as the same request.
    await page.press("Try again");
    await vi.waitFor(() => expect(page.sent).toHaveBeenCalledWith(after));
    const sends = page.asked.filter(([url]) => url.endsWith("/actions/send"))
      .map(([, r]) => [new Headers(r.headers).get("X-Request-ID"), r.body]);
    expect(sends).toHaveLength(2);
    expect(sends[1]).toEqual(sends[0]);
  } finally { page.close(); }
});

it("send shows the new review when the effects differ", async () => {
  const clean = { ...full, warnings: [] };
  const differs = Response.json({ errorCode: "REVIEW_CHANGED" }, { status: 409 });
  const page = await open(ready, [clean, differs, { ...clean, token: "other", mail: [] }]);
  try {
    await page.press("Review before sending");
    await vi.waitFor(() => expect(button(page.root, "Send now")?.disabled).toBe(false));
    await page.press("Send now");
    await vi.waitFor(() => expect(shown(page.root)).toContain("so nothing was sent"));
    expect(shown(page.root)).not.toContain("Invitation by mail: Jo");
    expect(page.sent).not.toHaveBeenCalled();
    expect(work("a")!.action).toBeUndefined();
  } finally { page.close(); }
});

it("ignores a review that arrived after a newer revision", async () => {
  vi.useFakeTimers();
  let finish!: (value: unknown) => void;
  const page = await open(ready, [new Promise(resolve => { finish = resolve; })]);
  try {
    await page.press("Review before sending");
    await vi.advanceTimersByTimeAsync(0);
    expect(page.asked).toHaveLength(1);
    track({ ...ready, revision: "2" });
    finish(full);
    await vi.advanceTimersByTimeAsync(0);
    expect(shown(page.root)).toContain("has changed since");
    expect(shown(page.root)).not.toContain("can be sent");
  } finally { page.close(); vi.useRealTimers(); }
});

it("shows the text that might be missing", async () => {
  vi.useFakeTimers();
  const page = await open(ready, [{ ...full, errors: [{ target: "text", path: "t", message: "missing" }] }]);
  try {
    await page.press("Review before sending");
    await vi.advanceTimersByTimeAsync(0);
    expect(document.activeElement).toBe(page.root.querySelector("section[role=alert]"));
    await page.press("Show");
    await nextTick();
    expect(document.activeElement?.id).toBe("text-t");
  } finally { page.close(); vi.useRealTimers(); }
});

it("lets the sender discard settings of a field that went away", async () => {
  const page = await open(ready, []);
  try {
    work("a")!.settings = { f: { id: "f", op: "properties", label: "Rent", ownerId: "2", props: {} } };
    track({ ...ready, fields: [], revision: "2" });
    await nextTick();
    expect(page.root.textContent).toContain("“Rent” is gone");
    await page.press("Discard these settings");
    expect(work("a")!.settings).toEqual({});
  } finally { page.close(); }
});

it("reports lost access while checking whether a send arrived", async () => {
  vi.useFakeTimers();
  const denied = Response.json({ errorCode: "ENVELOPE_DOES_NOT_EXIST" }, { status: 400 });
  const page = await open(ready, [{ ...full, warnings: [] }, new Response(null, { status: 502 }), denied]);
  try {
    await page.press("Review before sending");
    await vi.advanceTimersByTimeAsync(0);
    await page.press("Send now");
    await vi.advanceTimersByTimeAsync(0);
    expect(page.unavailable).toHaveBeenCalledOnce();
  } finally { page.close(); vi.useRealTimers(); }
});

it("shows the sender's words only to those who get mail", async () => {
  for (const delivery of ["text", "whatsapp", "bothWhatsapp"] as const) {
    const people = [...ready.people, { ...ready.people[1], id: "3", name: "Pat", kind: "carbonCopy" as const, delivery }];
    const { root, press, close } = await open({ ...ready, people }, [full]);
    try {
      await press("Review before sending");
      await vi.waitFor(() => expect(shown(root)).toContain("can be sent as shown"));
      expect(shown(root).includes("Copy subject")).toBe(delivery === "bothWhatsapp");
    } finally {
      close();
    }
  }
});
