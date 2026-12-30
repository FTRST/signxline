import { createApp, h, nextTick } from "vue";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { accept, affected, clearSession, type Session, type Snapshot } from "./api";
import Documents from "./Documents.vue";
import { attach, dirty, keep, track, work } from "./queue";

const documents = ["lease.pdf", "terms.pdf"].map((name, i) => ({ id: String(i + 1), name, source: "original", revision: "1", state: "ready" as const, pages: 1 }));
const field = (id: string, parent: string, source = "ordinary") => ({ id, parent, source, protected: source !== "ordinary" });
const snap = (revision: string, more: object = {}) => ({ id: "a", version: revision, revision, subject: "", message: "",
  owner: "Pat", status: "created", rights: ["save", "files", "delete"], locks: [], turns: [], files: [], completion: "none", notice: { defaults: true, remind: false, delay: 0, repeat: 0, expire: false, days: 0, warn: 0 },
  defaults: { defaults: true, remind: false, delay: 0, repeat: 0, expire: false, days: 0, warn: 0 }, workflow: { phase: "draft", waits: [], visits: [], pauses: [], branches: [], due: [] }, documents, people: [], held: [],
  dependencies: [field("x", "1"), field("y", "1"), field("z", "2", "anchor")], ...more }) as unknown as Snapshot;
const ok = (value: unknown) => ({ ok: true, status: 200, json: async () => value });
const saved = (revision: string, more: object) => ok({ ref: { kind: "envelope", id: "a", revision }, snapshot: snap(revision, more) });

let fetch: ReturnType<typeof vi.fn>;
let root: HTMLElement;
let app: ReturnType<typeof createApp>;
const button = (name: string) => [...root.querySelectorAll("button")].find(b => b.textContent === name);
const click = async (name: string) => { button(name)!.click(); await nextTick(); };
const pick = (name: string, file: File) => {
  const input = root.querySelector<HTMLInputElement>(`input[name=${name}]`)!;
  Object.defineProperty(input, "files", { value: [file] });
  input.dispatchEvent(new Event("change"));
};
const edits = () => fetch.mock.calls.filter(([, o]) => o.method === "PATCH").map(([, o]) => [o.headers["If-Match"], JSON.parse(o.body).edits]);

beforeEach(() => {
  fetch = vi.fn();
  vi.stubGlobal("fetch", fetch);
  accept({ account: "42", scope: "one", csrf: "token", rights: ["list"] } as unknown as Session);
  keep("one", 60000);
  track(snap("1"));
  root = document.createElement("div");
  app = createApp({ render: () => h(Documents, { work: work("a")! }) });
  app.mount(root);
});
afterEach(() => {
  app.unmount();
  keep();
  clearSession();
  vi.unstubAllGlobals();
});

it("documents lists only the selected file's fields", () => {
  expect(affected("1", [field("a", "1"), field("b", "2")])).toEqual(["a"]);
});

it("documents names the fields before a file is removed with them", async () => {
  await click("Remove lease.pdf");
  expect(root.textContent).toContain("2 fields on it are deleted:");
  expect([...root.querySelectorAll("ul li")].map(l => l.textContent)).toEqual(["x", "y"]);
  expect(fetch).not.toHaveBeenCalled();
  fetch.mockResolvedValueOnce(saved("2", { documents: documents.slice(1), dependencies: [], missing: [], fields: [], fieldTypes: [] }));
  await click("Remove the file");
  await vi.waitFor(() => expect(root.textContent).not.toContain("lease.pdf"));
  expect(edits()).toEqual([['"1"', [{ op: "removeFile", id: "1", deleteIds: ["x", "y"] }]]]);
});

it("documents keeps a file whose fields can't be deleted", async () => {
  for (const action of ["Remove", "Replace"]) {
    await click(action + " terms.pdf");
    expect(root.textContent).toContain("can't be replaced or removed here");
    expect(button("Remove the file")).toBeUndefined();
    expect(root.querySelector("input[name=replacement]")).toBeNull();
    await click("Cancel");
  }
});

it("documents moves a file", async () => {
  expect(button("Move lease.pdf up")!.disabled).toBe(true);
  expect(button("Move terms.pdf down")!.disabled).toBe(true);
  fetch.mockResolvedValueOnce(saved("2", { documents: [...documents].reverse() }));
  await click("Move lease.pdf down");
  await vi.waitFor(() => expect(root.querySelector("bdi")!.textContent).toBe("terms.pdf"));
  expect(edits()).toEqual([['"1"', [{ op: "orderFiles", ids: ["2", "1"] }]]]);
});

it("documents repeats a lost upload and then replaces the file", async () => {
  await click("Replace lease.pdf");
  fetch.mockRejectedValueOnce(new TypeError("offline"));
  pick("replacement", new File(["%PDF-"], "new.pdf"));
  await vi.waitFor(() => expect(root.textContent).toContain("This file was not added"));
  expect(dirty()).toBe(true);
  expect(button("Remove terms.pdf")!.disabled).toBe(true);
  // Someone else's save, loaded meanwhile, keeps the file.
  track(snap("5", { documents: documents.map(d => ({ ...d, revision: "prepared" })) }));
  await nextTick();
  expect(root.textContent).toContain("new.pdf");
  fetch.mockResolvedValueOnce(ok({ handle: "opaque" })).mockResolvedValueOnce(saved("6", { dependencies: [], missing: [], fields: [], fieldTypes: [] }));
  await click("Try again");
  await vi.waitFor(() => expect(dirty()).toBe(false));
  const [first, second] = fetch.mock.calls.map(([, o]) => o);
  for (const name of ["X-Request-ID", "If-Match"]) expect(second.headers.get(name)).toBe(first.headers.get(name));
  expect(second.body.get("envelopeId")).toBe("a");
  expect(second.body.get("file").name).toBe("new.pdf");
  expect(edits()).toEqual([['"5"', [{ op: "replaceFile", id: "1", handle: "opaque", deleteIds: ["x", "y"] }]]]);
});

it.each([{ documents: [] }, { documents: [{ ...documents[0], source: "other" }] }, { dependencies: [] }])(
  "drops a replacement when its file or fields changed", async more => {
    const old = { id: "1", revision: "original", deleteIds: ["x", "y"] };
    const file = new File(["a"], "new.pdf");
    track(snap("2", more));
    await attach("a", file, old);
    expect(fetch).not.toHaveBeenCalled();
    expect(root.textContent).toContain("file has changed");
    track(snap("3"));
    let finish!: (value: unknown) => void;
    const uploaded = new Promise(resolve => { finish = resolve; });
    let started!: () => void;
    const start = new Promise<void>(resolve => { started = resolve; });
    fetch.mockImplementationOnce(() => { started(); return uploaded; });
    const saving = attach("a", file, old);
    await start;
    track(snap("4", more));
    finish(ok({ handle: "opaque" }));
    await saving;
    expect(edits()).toEqual([]);
    expect(work("a")!.upload).toBeUndefined();
    expect(root.textContent).toContain("file has changed");
  });

it.each(["upload", "save"])("drops a stale replacement after a 412 during %s", async phase => {
  if (phase === "save") fetch.mockResolvedValueOnce(ok({ handle: "stored" }));
  fetch.mockResolvedValueOnce(Response.json({ errorCode: "REVISION_CHANGED" }, { status: 412 }))
    .mockResolvedValueOnce(ok(snap("2", { documents: [{ ...documents[0], source: "changed" }] })));
  await attach("a", new File(["a"], "new.pdf"), { id: "1", revision: "original", deleteIds: ["x", "y"] });
  expect(work("a")!.pending).toEqual([]);
  expect(work("a")!.upload).toBeUndefined();
  expect(root.textContent).toContain("file has changed");
  expect(button("Try again")).toBeUndefined();
});

it("keeps removal and ordering available without upload", async () => {
  work("a")!.base!.rights = ["save", "organize", "delete"];
  await nextTick();
  expect(root.querySelector("[name=addition]")).toBeNull();
  expect(button("Replace lease.pdf")).toBeUndefined();
  expect(button("Remove lease.pdf")).toBeDefined();
  expect(root.textContent).toMatch(/down/i);
});
