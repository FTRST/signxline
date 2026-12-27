import { createApp, h, nextTick } from "vue";
import { expect, it, vi } from "vitest";
import * as api from "./api";
import Draft from "./Draft.vue";
import { keep, track, work } from "./queue";

const none = { defaults: true, remind: false, delay: 0, repeat: 0, expire: false, days: 0, warn: 0 };
const person = (id: string, name: string, more = {}) => ({ id, kind: "signer", name, email: `${name}@example.test`, order: 1,
  embedded: false, eligible: true, incomplete: false, hasCode: false, locked: false, ...more });
const base = {
  id: "a", version: "1", revision: "1", rights: ["save"], subject: "Lease", message: "", status: "created",
  locks: [], dependencies: [], held: [], missing: [{ id: "t", personId: "2", query: "Sign", kind: "signHere", required: true }],
  fieldTypes: [], notice: none, defaults: none,
  people: [person("1", "Mina", { embedded: true, hasCode: true }), person("2", "Jo")],
  documents: [{ id: "1", name: "lease.pdf", revision: "1", state: "waiting", pages: 0 }],
  fields: [{ id: "f", type: "text", ownerId: "2", documentId: "1", page: 1, label: "text", source: "ordinary", box: { x: 1, y: 1, width: 9, height: 9 }, props: {} }],
  workflow: { phase: "draft", visits: [], pauses: [], branches: [], due: [] },
} as unknown as api.Snapshot;
const ready = { ...base, documents: [{ ...base.documents[0], state: "ready" as const, pages: 1 }] };
const full: api.Review = {
  token: "secret", errors: [], warnings: ["overlap:f"], deadlines: [{ kind: "expire", at: "2027-05-01T10:00:00Z" }],
  delivery: [
    { id: "1", order: 1, method: "application", subject: "Lease", body: "", completionCopy: false },
    { id: "2", order: 1, method: "mail", subject: "Private", body: "Two\nlines", completionCopy: true },
  ],
  mail: [{ name: "Jo", email: "jo@example.test", kind: "invitation", when: "now" },
    { name: "Pat", email: "pat@example.test", kind: "completed", when: "end" }],
};

async function open(start: api.Snapshot, answers: (Response | object)[]) {
  const asked: [string, RequestInit][] = [];
  vi.stubGlobal("fetch", vi.fn(async (url: string, init: RequestInit) => {
    if (url.includes("/pages")) return Response.json({ pages: [] });
    asked.push([url, init]);
    const next = answers.shift();
    if (!next) throw new Error("Unexpected request " + url);
    return next instanceof Response ? next : Response.json(next);
  }));
  api.accept({ account: "42", scope: "one", csrf: "token", rights: ["list"] } as unknown as api.Session);
  keep("one", 60000);
  track(start);
  const root = document.createElement("div");
  document.body.append(root);
  const stale = vi.fn();
  const app = createApp({ render: () => h(Draft, { work: work("a")!, onStale: stale }) });
  app.mount(root);
  const press = async (text: string) => {
    [...root.querySelectorAll("button")].find(b => b.textContent!.trim() === text)!.click();
    await nextTick();
  };
  const close = () => { app.unmount(); root.remove(); keep(); api.clearSession(); vi.unstubAllGlobals(); };
  return { root, asked, press, stale, close };
}
const shown = (root: HTMLElement) => (root.querySelector("section") as HTMLElement).textContent!;

it("review waits for the files, then shows who is told what and when", async () => {
  const { root, asked, press, close } = await open(base, [full]);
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
    for (const part of ["Your own application has to open", "Has to enter an access code", "Private", "Two\nlines", "lease.pdf · 1 page",
      "Text · Jo · Page 1: This field overlaps", "Invitation: Jo", "Completed files: Pat", "Expires:", "1 field"]) expect(text).toContain(part);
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
    { target: "person", path: "2", message: "role" }, { target: "text", path: "t", message: "missing" },
    { target: "field", path: "f", message: "clipped" }, { target: "envelope", path: "", message: "NEW_CODE" },
  ];
  const { root, press, close } = await open(ready, [{ ...full, token: undefined, delivery: [], mail: [], warnings: [], deadlines: [], errors }]);
  try {
    await press("Review before sending");
    await vi.waitFor(() => expect(shown(root)).toContain("put right first"));
    const text = shown(root);
    for (const part of ["Jo has a role without a name", "“Sign” is required", "Text · Jo · Page 1 The text doesn't fit", "refused it: NEW_CODE"]) {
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
