import { createApp } from "vue";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import App from "./App.vue";
import { accept, clearSession, type Session, type Snapshot } from "./api";
import { changed, dirty, discard, enqueue, fields, flush, keep, local, reapply, track, work } from "./queue";

const snap = (revision: string, subject = "", more: object = {}) => ({
  id: "a", version: revision, revision, subject, message: "", owner: "Pat", status: "created",
  rights: ["save", "history", "files", "people", "messages", "notices", "send"], locks: [], turns: [], documents: [], dependencies: [], missing: [], fields: [], fieldTypes: [], people: [], held: [], files: [], completion: "none", notice: { defaults: true, remind: false, delay: 0, repeat: 0, expire: false, days: 0, warn: 0 },
  defaults: { defaults: true, remind: false, delay: 0, repeat: 0, expire: false, days: 0, warn: 0 }, workflow: { phase: "draft", waits: [], visits: [], pauses: [], branches: [], due: [] }, ...more,
}) as Snapshot;
const saved = (revision: string, subject: string, message = "") => ({
  ref: { kind: "envelope", id: "a", revision }, snapshot: snap(revision, subject, { message }),
});
const ok = (value: unknown) => ({ ok: true, status: 200, json: async () => value });
const no = (status: number, errorCode?: string) => ({ ok: false, status, json: async () => ({ errorCode }) });
const identity = () => ({ account: "42", name: "Pat", scope: "one", csrf: "secret", accounts: [],
  rights: ["list", "logout"], expiresAt: new Date(Date.now() + 8 * 3600000).toISOString() }) as unknown as Session;
const typed = (value: string) => enqueue("a", [{ op: "setSubject", value }]);

let fetch: ReturnType<typeof vi.fn>;
const writes = () => fetch.mock.calls.filter(([, o]) => o.method === "PATCH")
  .map(([, o]) => ({ on: o.headers["If-Match"], key: o.headers["X-Request-ID"], body: o.body }));

beforeEach(() => {
  vi.useFakeTimers();
  fetch = vi.fn();
  vi.stubGlobal("fetch", fetch);
  accept(identity());
  keep("one", 48 * 3600000);
  track(snap("1"));
});
afterEach(() => {
  keep();
  clearSession();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

it("coalesces typing and sends one save at a time", async () => {
  let reply!: (value: unknown) => void;
  fetch.mockReturnValueOnce(new Promise(resolve => { reply = resolve; }))
    .mockResolvedValueOnce(ok(saved("3", "ABC")));
  typed("A");
  typed("AB");
  expect(work("a")!.state).toBe("unsaved");
  const first = flush("a");
  typed("ABC");
  const second = flush("a");
  await vi.advanceTimersByTimeAsync(0);
  expect(writes()).toHaveLength(1);
  expect(work("a")!.state).toBe("saving");
  reply(ok(saved("2", "AB")));
  await Promise.all([first, second]);
  expect(writes().map(w => [w.on, JSON.parse(w.body).edits])).toEqual([
    ['"1"', [{ op: "setSubject", value: "AB" }]],
    ['"2"', [{ op: "setSubject", value: "ABC" }]],
  ]);
  expect(writes()[0].key).not.toBe(writes()[1].key);
  expect(work("a")!.state).toBe("saved");
  typed("D");
  typed("ABC");
  await flush("a");
  expect(writes()).toHaveLength(2);
});

it("stops at a conflict until edits are chosen", async () => {
  fetch.mockResolvedValueOnce(no(412, "REVISION_CHANGED")).mockResolvedValueOnce(ok(snap("5", "Theirs")));
  typed("Mine");
  enqueue("a", [{ op: "setMessage", value: "Hello" }]);
  await flush("a");
  expect(work("a")!.state).toBe("conflict");
  typed("Mine again");
  await flush("a");
  const { fresh, pending } = work("a")!;
  await reapply(fresh!, []);
  await reapply(snap("4", "Old"), pending);
  expect(writes()).toHaveLength(1);
  fetch.mockResolvedValueOnce(ok(saved("6", "Theirs", "Hello")));
  await reapply(fresh!, pending.filter(e => e.op === "setMessage"));
  expect(writes()[1]).toMatchObject({ on: '"5"', body: '{"edits":[{"op":"setMessage","value":"Hello"}]}' });
  expect(local(work("a")!, "setSubject")).toBe("Theirs");
  expect(work("a")!.state).toBe("saved");
});

it.each(["deleted", "sent"])("never applies edits to a %s draft", async mode => {
  const sent = snap("5", "", { status: "sent", rights: [] });
  if (mode === "sent") fetch.mockResolvedValueOnce(no(400, "ENVELOPE_INVALID_STATUS")).mockResolvedValueOnce(ok(sent));
  else fetch.mockResolvedValueOnce(no(400, "ENVELOPE_DOES_NOT_EXIST"));
  typed("Mine");
  await flush("a");
  if (mode === "deleted") { expect(work("a")!.base).toBeUndefined(); expect(work("a")!.fresh).toBeUndefined(); }
  await reapply(mode === "sent" ? work("a")!.fresh! : snap("1"), work("a")!.pending);
  await flush("a");
  expect(writes()).toHaveLength(1);
  expect(local(work("a")!, "setSubject")).toBe("Mine");
  discard("a");
  expect(work("a")).toBeUndefined();
});

it("finds a save whose answer was lost without sending it again", async () => {
  fetch.mockRejectedValueOnce(new TypeError("offline"))
    .mockResolvedValueOnce(ok(saved("2", "Mine").ref)).mockResolvedValueOnce(ok(snap("2", "Mine")));
  typed("Mine");
  await flush("a");
  expect(writes()).toHaveLength(1);
  expect(fetch.mock.calls[1][0]).toBe("/console/api/receipts/" + writes()[0].key);
  expect(work("a")!.state).toBe("saved");
});

it("repeats only identical bytes, and only if the server has no receipt", async () => {
  fetch.mockRejectedValue(new TypeError("offline"));
  typed("Mine");
  await flush("a");
  expect(work("a")!.state).toBe("failed");
  typed("Mine, longer");
  await flush("a");
  expect(writes()).toHaveLength(1);
  fetch.mockResolvedValueOnce(no(404, "RESOURCE_NOT_FOUND")).mockResolvedValueOnce(ok(saved("2", "Mine")))
    .mockResolvedValueOnce(ok(saved("3", "Mine, longer")));
  await flush("a");
  expect(writes()).toHaveLength(3);
  expect(writes()[1]).toEqual(writes()[0]);
  expect(writes()[2]).toMatchObject({ on: '"2"', body: '{"edits":[{"op":"setSubject","value":"Mine, longer"}]}' });
});

it("asks again once a lost save is older than its receipt", async () => {
  fetch.mockRejectedValue(new TypeError("offline"));
  typed("Mine");
  await flush("a");
  await vi.advanceTimersByTimeAsync(24 * 3600000);
  fetch.mockResolvedValueOnce(ok(snap("2", "Theirs")));
  await flush("a");
  expect(writes()).toHaveLength(1);
  expect(work("a")!.halted).toBe("expired");
});

it("keeps refused and invalid edits, and drops them with the session", async () => {
  enqueue("a", [{ op: "setMessage", value: "x".repeat(10001) }]);
  await flush("a");
  expect(fetch).not.toHaveBeenCalled();
  expect(work("a")!.state).toBe("unsaved");
  enqueue("a", [{ op: "setMessage", value: "short" }]);
  fetch.mockResolvedValueOnce(no(400, "INVALID_REQUEST_PARAMETER"));
  await flush("a");
  expect(work("a")!.state).toBe("failed");
  expect(changed(work("a")!)).toBe(true);
  fetch.mockResolvedValueOnce(no(401));
  await expect(flush("a")).rejects.toThrow("401");
  // Until the page has said what is lost.
  expect(dirty()).toBe(true);
  keep();
  expect(work("a")).toBeUndefined();
});

it("edits in the page, survives a hidden tab and guards leaving", async () => {
  keep();
  let server = snap("1", "Lease");
  let online = true;
  fetch.mockImplementation(async (url: string, options: RequestInit) => {
    if (options.method === "PATCH") {
      if (!online) throw new TypeError("offline");
      const { edits } = JSON.parse(options.body as string);
      server = snap(String(+server.revision + 1), edits[0].value);
      return ok({ ref: { kind: "envelope", id: "a", revision: server.revision }, snapshot: server });
    }
    if (url.endsWith("/session")) return ok(identity());
    if (url.includes("/receipts/")) { if (online) return no(404); throw new TypeError("offline"); }
    if (url.endsWith("/history")) return ok({ version: server.version, events: [] });
    if (url.endsWith("/a")) return ok(server);
    return ok({ total: 1, rows: [{ ...server, nextPeople: [], changedAt: "2027-01-15T08:00:00Z" }] });
  });
  const root = document.createElement("div");
  const app = createApp(App);
  const settle = () => vi.advanceTimersByTimeAsync(0);
  const click = async (text: string) => {
    [...root.querySelectorAll("button")].find(b => b.textContent!.includes(text))!.click();
    await settle();
  };
  const input = () => root.querySelector<HTMLInputElement>("[name=subject]")!;
  const type = async (value: string) => {
    input().value = value;
    input().dispatchEvent(new Event("input"));
    await settle();
  };
  const closing = () => !window.dispatchEvent(new Event("beforeunload", { cancelable: true }));
  const confirm = vi.fn(() => false);
  vi.stubGlobal("confirm", confirm);
  try {
    app.mount(root);
    await settle();
    await click("Lease");
    expect(closing()).toBe(false);
    await type("Rent");
    expect(root.textContent).toContain("Unsaved changes");
    expect(closing()).toBe(true);
    input().dispatchEvent(new Event("blur"));
    await settle();
    expect(root.querySelector("h2")!.textContent).toBe("Rent");
    expect(root.querySelector("form [role=status]")!.textContent).toBe("Saved");
    expect(root.textContent).toContain("Show current history");
    expect(closing()).toBe(false);

    online = false;
    await type("Offline");
    const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
    document.dispatchEvent(new Event("visibilitychange"));
    await settle();
    expect(root.querySelector("[name=subject]")).toBeNull();
    hidden.mockRestore();
    document.dispatchEvent(new Event("visibilitychange"));
    await settle();
    expect(input().value).toBe("Offline");
    expect(root.textContent).toContain("Not saved");
    await click("Back");
    expect(confirm).toHaveBeenCalledTimes(1);
    expect(input().value).toBe("Offline");
    await click("Sign out");
    expect(confirm).toHaveBeenCalledTimes(2);

    online = true;
    const before = writes().length;
    await click("Back");
    expect(writes()).toHaveLength(before + 1);
    expect(server.subject).toBe("Offline");
    expect(confirm).toHaveBeenCalledTimes(2);
    expect(root.querySelector("[name=subject]")).toBeNull();
    expect(root.textContent).toContain("Offline");
  } finally {
    app.unmount();
  }
});

it("shows both versions and applies only what is chosen", async () => {
  fetch.mockResolvedValueOnce(no(412)).mockResolvedValueOnce(ok(snap("5", "Theirs")));
  typed("Mine");
  await flush("a");
  const Draft = (await import("./Draft.vue")).default;
  const root = document.createElement("div");
  const app = createApp(Draft, { work: work("a")! });
  document.body.append(root);
  try {
    app.mount(root);
    expect(root.textContent).toContain("Theirs");
    expect(root.textContent).toContain("Mine");
    const apply = [...root.querySelectorAll("button")].find(b => b.textContent!.includes("Apply"))!;
    expect(apply.disabled).toBe(true);
    root.querySelector<HTMLInputElement>("[type=checkbox]")!.click();
    await vi.advanceTimersByTimeAsync(0);
    expect(apply.disabled).toBe(false);
    fetch.mockResolvedValueOnce(ok(saved("6", "Mine")));
    root.querySelector("form")!.dispatchEvent(new Event("submit", { cancelable: true }));
    await vi.advanceTimersByTimeAsync(0);
    expect(writes()[1]).toMatchObject({ on: '"5"' });
  } finally {
    app.unmount();
    root.remove();
  }
});

it("coalesces replacements within a batch in last edit order", () => {
  enqueue("a", [{op:"setSubject",value:"A"},{op:"setMessage",value:"B"},{op:"setSubject",value:"C"}]);
  expect(work("a")!.pending.map(e => "value" in e && e.value)).toEqual(["B","C"]);
});

it("only reloads after a confirmed receipt", async () => {
  fetch.mockRejectedValueOnce(Error()).mockResolvedValueOnce(ok(saved("2","X").ref))
    .mockResolvedValueOnce(no(404)).mockResolvedValueOnce(ok(snap("2","X")));
  typed("X");
  await flush("a");
  expect(writes()).toHaveLength(1);
  await flush("a");
  expect(fetch.mock.calls[3][0]).toMatch(/envelopes\/a$/);
  expect(work("a")!.state).toBe("saved");
});

it("checks retention after lookup", async () => {
  fetch.mockRejectedValueOnce(Error()).mockImplementationOnce(async () => {
    vi.setSystemTime(Date.now()+86400000);
    return no(404);
  }).mockResolvedValueOnce(ok(snap("2")));
  typed("X");
  await flush("a");
  expect(writes()).toHaveLength(1);
  expect(work("a")!.halted).toBe("expired");
});

it("withholds success with invalid queued work and allows conflict correction", async () => {
  fetch.mockResolvedValueOnce(ok(saved("2","X")));
  typed("X");
  const result = flush("a");
  enqueue("a", [{op:"setMessage",value:"x".repeat(10001)}]);
  expect.soft(await result).toBeUndefined();
  const item = work("a")!;
  item.halted = "changed";
  item.fresh = snap("3");
  const app = createApp((await import("./Draft.vue")).default,{work:item});
  const root = document.createElement("div");
  app.mount(root);
  try {
    expect(root.textContent).toContain("10,000");
    const field = root.querySelector("textarea")!;
    field.value = "short";
    field.dispatchEvent(new Event("input"));
    await vi.advanceTimersByTimeAsync(0);
    expect(root.textContent).not.toContain("10,000");
  } finally { app.unmount(); }
});

it.each(["locked","gone","leave"])("rechecks a reopened draft before showing or saving it (%s)", async mode => {
  track(snap("1","Private"));
  enqueue("a", [{op:"setMessage",value:"Mine"}]);
  fetch.mockRejectedValueOnce(Error()).mockResolvedValueOnce(ok({version:"2",events:[]}));
  const root = document.createElement("div");
  const app = createApp((await import("./Progress.vue")).default,{id:"a"});
  const settle = () => vi.advanceTimersByTimeAsync(0);
  app.mount(root);
  try {
    await settle();
    expect(root.querySelector("textarea")).toBeNull();
    expect(writes()).toHaveLength(0);
    let reply!: (v:unknown)=>void;
    fetch.mockResolvedValueOnce(ok(snap("1","New",{version:"2",rights:mode==="locked"?[]:["save","messages"]})))
      .mockResolvedValueOnce(ok({version:"2",events:[]}))
      .mockReturnValueOnce(new Promise(resolve=>{reply=resolve;}));
    root.querySelector<HTMLButtonElement>("[role=alert] button")!.click();
    await settle();
    if (mode==="locked") {
      expect(root.textContent).toContain("no longer be edited");
      expect(writes()).toHaveLength(0);
      return;
    }
    expect(writes()).toHaveLength(1);
    if (mode==="leave") {
      vi.stubGlobal("confirm",()=>true);
      root.querySelector("button")!.click();
      root.querySelector("button")!.click();
      await settle();
      expect(work("a")).toBeUndefined();
      reply(ok(saved("3","Late")));
    } else reply(no(404,"ENVELOPE_DOES_NOT_EXIST"));
    await settle();
    expect(root.textContent).not.toContain("Late");
    expect(writes()).toHaveLength(1);
    if(mode==="gone"){
      expect(root.textContent).toContain("Mine");
      expect(root.textContent).not.toMatch(/Private|New|History/);
    }
  } finally { app.unmount(); }
});

it.each([400, 412])("withholds the first success after a later %i", async status => {
  fetch.mockResolvedValueOnce(ok(saved("2", "One")))
    .mockResolvedValueOnce(no(status)).mockResolvedValueOnce(ok(snap("3", "Other")));
  typed("One");
  const result = flush("a");
  typed("Two");
  expect(await result).toBeUndefined();
  expect(writes()).toHaveLength(2);
  expect(work("a")!.state).toBe(status === 412 ? "conflict" : "failed");
});

it("clears the loaded history and server values on a denied save", async () => {
  fetch.mockResolvedValueOnce(ok(snap("1", "Private", {message:"Secret"})))
    .mockResolvedValueOnce(ok({version:"1", events:[{at:"2027-01-15T08:00:00Z",actor:"Pat",kind:"Opened"}]}))
    .mockResolvedValueOnce(no(400, "ENVELOPE_DOES_NOT_EXIST"));
  const root = document.createElement("div");
  const app = createApp((await import("./Progress.vue")).default, {id:"a"});
  app.mount(root);
  try {
    await vi.advanceTimersByTimeAsync(0);
    expect(root.textContent).toContain("Opened");
    typed("Mine");
    await flush("a");
    await vi.advanceTimersByTimeAsync(0);
    expect(root.textContent).toContain("Mine");
    expect(root.textContent).not.toMatch(/Pat|Opened|Private|Secret/);
    expect(work("a")!.base).toBeUndefined();
    expect(work("a")!.fresh).toBeUndefined();
    expect(writes()).toHaveLength(1);
  } finally { app.unmount(); }
});

it("keeps edits of two files apart", async () => {
  const documents = ["1", "2", "3"].map(id => ({ id, name: id, revision: "1", state: "ready" as const, pages: 1 }));
  track(snap("1", "", { documents }));
  const remove = (id: string, deleteIds: string[]) => ({ op: "removeFile" as const, id, deleteIds });
  enqueue("a", [remove("1", ["x"]), remove("2", []), remove("1", ["x", "y"]), { op: "orderFiles", ids: ["3"] }]);
  expect(work("a")!.pending).toEqual([remove("2", []), remove("1", ["x", "y"]), { op: "orderFiles", ids: ["3"] }]);
  // One that another person removed already needs no save, the other still does.
  enqueue("a", [remove("9", [])]);
  expect(work("a")!.pending).toHaveLength(3);
});

const place = { op: "place", type: "text", ownerId: "1", documentId: "1", page: 1,
  box: { x: 10, y: 20, width: 120, height: 17 } } as const;

it("keeps two placements at the same position", () => {
  enqueue("a", [place, place]);
  expect(work("a")!.pending).toEqual([place, place]);
});

it("copies the intermediate settings even when the original goes back to its saved value", () => {
  const original = { ...place, id: "t", props: {}, label: "Original", source: "ordinary" };
  track(snap("1", "", { fields: [original] }));
  const edit = { op: "properties", id: "t", label: "Copy", ownerId: "1", props: {} } as const;
  enqueue("a", [edit, { op: "duplicate", id: "t", box: place.box }, { ...edit, label: "Original" }]);
  expect(fields(work("a")!).map(f => f.label)).toEqual(["Original", "Copy"]);
  expect(work("a")!.pending).toHaveLength(3);
});

it("keeps later placements and drops moves of a field the refused attempt would have added", async () => {
  fetch.mockResolvedValueOnce(no(400, "INVALID_REQUEST_PARAMETER")).mockResolvedValueOnce(ok(saved("2", "")));
  enqueue("a", [place]);
  const saving = flush("a");
  const later = { ...place, box: { ...place.box, x: 80 } };
  enqueue("a", [later, { ...place, id: "missing" }]);
  await saving;
  expect(work("a")).toMatchObject({ refused: true, pending: [later] });
  expect(fields(work("a")!).map(f => f.box.x)).toEqual([80]);
  await flush("a");
  expect(JSON.parse(writes()[1].body).edits).toEqual([later]);
});

for (const changed of ["delivery", "check", "neither"]) {
  it(`compares both numbers after losing a save with ${changed} changed`, async () => {
    const person = { id: "1", name: "Pat", kind: "signer" as const, order: 1, email: "pat@example.test" };
    const address = { countryCode: "1", number: "4155550100" };
    fetch.mockRejectedValue(new TypeError("offline"));
    enqueue("a", [{ op: "person", ...person, delivery: { method: "both", address },
      check: { method: "text", numbers: ["4155550101"] } }]);
    await flush("a");
    await vi.advanceTimersByTimeAsync(24 * 3600000);
    fetch.mockResolvedValueOnce(ok(snap("2", "", { people: [{ ...person, delivery: "both",
      address: changed === "delivery" ? { ...address, number: "4155550102" } : address,
      verification: { method: "text", numbers: [changed === "check" ? "4155550103" : "4155550101"] } }] })));
    await flush("a");
    expect(work("a")!.state).toBe(changed === "neither" ? "saved" : "conflict");
  });
}

it("coalesces brand choices and recognises the same choice after a conflict", async () => {
  const brand = { id: "blue", name: "Blue" };
  fetch.mockResolvedValueOnce(no(412)).mockResolvedValueOnce(ok(snap("2", "", { brand })));
  enqueue("a", [{ op: "setBrand", value: "red" }]);
  enqueue("a", [{ op: "setBrand", value: brand.id }]);
  expect(local(work("a")!, "setBrand")).toBe("blue");
  await flush("a");
  expect(JSON.parse(writes()[0].body).edits).toEqual([{ op: "setBrand", value: "blue" }]);
  expect(work("a")!.state).toBe("saved");
  expect(work("a")!.base?.brand).toEqual(brand);
});

it("labels the draft brand separately and honours the lock and message rights", async () => {
  const Draft = (await import("./Draft.vue")).default;
  const brand = { id: "blue", name: "Blue" };
  track(snap("2", "", { brand, brands: [brand], brandLock: true }));
  const root = document.createElement("div");
  const app = createApp(Draft, { work: work("a")! });
  app.mount(root);
  try {
    expect(root.querySelector("label[for=draft-brand]")?.textContent).toBe("Brand");
    const select = root.querySelector<HTMLSelectElement>("#draft-brand")!;
    expect(select.disabled).toBe(true);
    expect(select.value).toBe("blue");
    expect(select.options.length).toBe(1);
    work("a")!.base!.rights = ["save"];
    await (await import("vue")).nextTick();
    expect(root.querySelector("#draft-brand")).toBeNull();
  } finally { app.unmount(); }
});
