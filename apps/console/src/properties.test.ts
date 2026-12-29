import { createApp, h, nextTick } from "vue";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { accept, clearSession, type Edit, type FieldInfo, type PropertiesEdit, type Session, type Snapshot } from "./api";
import Pages from "./Pages.vue";
import { applicable, below, beside, changed as after, current, isDate, overlaps, problem, same } from "./properties";
import { changed, enqueue, fields, flush, keep, track, work } from "./queue";

const box = { x: 100, y: 200, width: 120, height: 17 };
const at = { ownerId: "1", documentId: "1", page: 1, source: "ordinary" };
const text = { ...at, id: "t", type: "text", label: "Terms", box, props: { required: false, text: "" } } as FieldInfo;
const mark = { x: 300, y: 300, width: 12, height: 12 };
const option = (id: string, value: string, y: number) => ({ ...at, id, type: "radio", label: "Colour", groupId: "g",
  box: { ...mark, y }, props: { required: false, options: [{ value, selected: value === "red" }] } }) as FieldInfo;
const group = [option("a", "red", 300), option("b", "blue", 324)];

it("properties are only those that a type has", () => {
  expect(applicable("signHere")).toEqual(["required", "scale"]);
  expect(applicable("initialHere")).toEqual(["required", "scale"]);
  for (const type of ["dateSigned", "fullName", "firstName", "lastName", "emailAddress"]) expect(applicable(type)).toEqual(["font", "size"]);
  for (const type of ["company", "title"]) expect(applicable(type)).not.toContain("text");
  expect(applicable("note")).not.toContain("required");
  expect(applicable("numerical")).toEqual(expect.arrayContaining(["decimal", "lower", "upper"]));
  expect(applicable("checkbox")).toEqual(["required", "checked"]);
  expect(applicable("radio")).not.toContain("font");
  expect(applicable("constructor")).toEqual([]);
});

it("properties are checked by type", () => {
  const check = (type: string, props: object, label = "x") => problem(type, { label, props });
  for (const [scale, wrong] of [[0.49, "scale"], [0.5, undefined], [2, undefined], [2.01, "scale"], ["", "scale"]]) expect(check("signHere", { scale })).toBe(wrong);
  for (const good of ["02/29/2028", "12/31/0001"]) expect(isDate(good)).toBe(true);
  for (const bad of ["02/29/2027", "2/9/2027", "13/01/2027", "01/01/0000", "2027-01-01"]) expect(check("date", { text: bad })).toBe("date");
  expect([check("email", { text: "nobody" }), check("email", { text: "a@example.com" }), check("email", { text: "" })]).toEqual(["email", undefined, undefined]);
  expect([check("number", { text: "1e3" }), check("number", { text: "-12.5" })]).toEqual(["number", undefined]);
  expect(check("text", { text: "é".repeat(2001) })).toBe("long");
  for (const [props, wrong] of [[{ decimal: "1.234" }, "amount"], [{ upper: "1000000000" }, "amount"], [{ lower: "2", upper: "1" }, "bounds"],
    [{ decimal: "5", upper: "4.99" }, "bounds"], [{ lower: "-1", decimal: "0.10", upper: "" }, undefined]] as const) expect(check("numerical", props)).toBe(wrong);
  const two = (a: object, b: object) => ({ options: [{ value: "a", name: "A", selected: false, ...a }, { value: "b", name: "B", selected: false, ...b }] });
  expect(check("radio", two({}, {}))).toBeUndefined();
  expect(check("radio", two({}, {}), " ")).toBe("group");
  expect(check("radio", two({}, { value: "a" }))).toBe("names");
  expect(check("list", two({}, { value: "a" }))).toBeUndefined();
  expect(check("list", two({}, { name: " " }))).toBe("names");
  expect(check("list", two({ selected: true }, { selected: true }))).toBe("defaults");
  expect(check("list", { options: [] })).toBe("options");
});

it("properties of a group are those of all its options", () => {
  const all = [text, ...group];
  const edit = current(group[1], all);
  expect(edit).toEqual({ op: "properties", id: "b", ownerId: "1", label: "Colour", props: { required: false,
    options: [{ id: "a", value: "red", selected: true }, { id: "b", value: "blue", selected: false }] } });
  expect(same(edit, current(group[0], all))).toBe(true);
  const next: PropertiesEdit = { ...edit, ownerId: "2", label: "Shade", props: { required: true,
    options: [{ id: "b", value: "navy", selected: true }, { value: "green", selected: false, box: { ...mark, y: 348 } }] } };
  const made = after(all, next);
  expect(made.map(f => [f.id, f.ownerId, f.label, f.props.options?.[0].value])).toEqual(
    [["t", "1", "Terms", undefined], ["b", "2", "Shade", "navy"], ["", "2", "Shade", "green"]]);
  expect(same(current(made[1], made), next)).toBe(true);
});

it("properties find places and overlaps", () => {
  const page = { width: 612, height: 792 };
  expect(below(group.map(f => f.box), page)).toEqual({ ...mark, y: 348 });
  expect(below([{ ...mark, y: 780 }], page)).toEqual({ ...mark, y: 756 });
  expect(below([{ ...mark, y: 0 }, { ...mark, y: 780 }], page)).toBeUndefined();
  expect(beside(box, page)).toEqual({ ...box, x: 112, y: 212 });
  expect(beside({ x: 480, y: 770, width: 130, height: 20 }, page)).toEqual({ x: 468, y: 758, width: 130, height: 20 });
  expect(beside({ x: 0, y: 0, width: 613, height: 5 }, page)).toBeUndefined();
  const on = (id: string, x: number, y: number, page = 1) => ({ ...text, id, page, box: { ...box, x, y } });
  // Side by side is no overlap.
  const all = [on("1", 0, 0), on("2", 119, 16), on("3", 239, 0), on("4", 0, 17), on("5", 0, 0, 2)];
  expect([...overlaps(all)].map(([f, others]) => [f.id, others.map(o => o.id)])).toEqual([["1", ["2"]], ["2", ["1", "4"]], ["4", ["2"]]]);
});

const none = { defaults: true, remind: false, delay: 0, repeat: 0, expire: false, days: 0, warn: 0 };
let now: FieldInfo[];
let locked: object[];
let status: number;
let batches: Edit[][];
const snap = (revision: string) => ({ id: "a", revision, version: revision, rights: ["save", "place", "properties", "owner", "duplicate", "delete"], subject: "", message: "",
  notice: none, defaults: none, missing: [], dependencies: locked, held: [], locks: [], fields: now,
  people: [["1", "Mina"], ["2", "Jo"]].map(([id, name]) => ({ id, name, eligible: true })),
  documents: [{ id: "1", name: "Terms", revision: "d1", state: "ready", pages: 1 }],
  fieldTypes: [{ type: "radioGroup", width: 12, height: 12, scaled: false }, { type: "text", width: 120, height: 17, scaled: false }] }) as unknown as Snapshot;
let root: HTMLElement;
let app: ReturnType<typeof createApp> | undefined;
const settle = async () => { await new Promise(done => setTimeout(done)); await nextTick(); };
const find = <T extends HTMLElement>(css: string) => root.querySelector<T>(css)!;
const button = (name: string) => [...root.querySelectorAll("button")].find(b => (b.ariaLabel ?? b.textContent!).trim() === name)!;
const press = async (name: string) => { button(name).click(); await settle(); };
const enter = async (name: string, value: string) => {
  const input = find<HTMLInputElement>(`[name=${name}]`);
  input.value = value;
  input.dispatchEvent(new Event(input.tagName === "SELECT" ? "change" : "input"));
  await nextTick();
};
const mount = async () => {
  track(snap("1"));
  app = createApp({ render: () => h(Pages, { snapshot: work("a")!.base!, work: work("a")! }) });
  app.mount(root);
  await settle();
};
const choose = async (i: number) => { root.querySelectorAll<HTMLElement>("li > button[aria-pressed]")[i].click(); await settle(); };

beforeEach(() => {
  [now, locked, status, batches] = [[text, ...group], [], 200, []];
  root = document.body.appendChild(document.createElement("div"));
  vi.stubGlobal("fetch", vi.fn(async (path: string, options: RequestInit) => {
    const json = (value: unknown) => ({ ok: true, status: 200, json: async () => value });
    if (path.includes("/pages")) return json({ pages: [{ number: 1, width: 612, height: 792, widths: [480] }] });
    if (path.includes("/image")) return { ok: true, status: 200, blob: async () => new Blob(["x"]) };
    if (status !== 200) return { ok: false, status, headers: new Headers(), json: async () => ({ errorCode: "INVALID_REQUEST_PARAMETER" }) };
    batches.push(JSON.parse(options.body as string).edits);
    // The page's own idea of the result, with IDs for what is new.
    now = fields(work("a")!).map((f, i) => f.id ? f : { ...f, id: "n" + batches.length + i });
    const revision = String(batches.length + 1);
    return json({ ref: { kind: "envelope", id: "a", revision }, snapshot: snap(revision) });
  }));
  accept({ account: "42", scope: "one", csrf: "t", rights: ["list"] } as unknown as Session);
  keep("one", 60000);
});
afterEach(() => {
  app?.unmount();
  app = undefined;
  root.remove();
  keep();
  clearSession();
  vi.unstubAllGlobals();
});

it("properties are saved on Apply and kept until then", async () => {
  await mount();
  await choose(0);
  expect(find("[name=scale]")).toBeNull();
  expect(button("Apply the settings").disabled).toBe(true);
  await enter("text", "Hello");
  await enter("size", "14");
  await enter("owner", "2");
  expect(changed(work("a")!)).toBe(true);
  // Another field and back.
  await choose(1);
  expect(root.textContent).toContain("Has settings that aren't applied.");
  await choose(0);
  expect(find<HTMLTextAreaElement>("[name=text]").value).toBe("Hello");
  expect(batches).toEqual([]);
  await press("Apply the settings");
  expect(batches).toEqual([[{ op: "properties", id: "t", ownerId: "2", label: "Terms", props: { required: false, text: "Hello", size: 14 } }]]);
  expect([changed(work("a")!), button("Apply the settings").disabled]).toEqual([false, true]);

  // What the server refuses is typed again, and the rest goes on.
  status = 400;
  await enter("label", "Other");
  await press("Apply the settings");
  expect(root.textContent).toContain("The server didn't accept that.");
  expect(find<HTMLInputElement>("[name=label]").value).toBe("Other");
  expect(work("a")).toMatchObject({ state: "saved", pending: [], settings: { t: { label: "Other" } } });
  expect(work("a")!.attempt).toBeUndefined();
  await press("Undo what isn't applied");
  expect([find<HTMLInputElement>("[name=label]").value, changed(work("a")!)]).toEqual(["Terms", false]);
});

it("properties change, copy and delete a group as one", async () => {
  await mount();
  await choose(1);
  await press("Add an option");
  await enter("value2", "blue");
  expect(root.textContent).toContain("a value of its own");
  expect(button("Apply the settings").disabled).toBe(true);
  await enter("value2", "green");
  root.querySelectorAll<HTMLInputElement>("[name=first]")[2].click();
  await nextTick();
  await press("Apply the settings");
  expect(batches[0]).toEqual([{ op: "properties", id: "a", ownerId: "1", label: "Colour", props: { required: false, options: [
    { id: "a", value: "red", selected: false }, { id: "b", value: "blue", selected: false },
    { value: "green", selected: true, box: { ...mark, y: 348 } }] } }]);
  await press("Duplicate");
  expect(batches[1]).toEqual([{ op: "duplicate", id: "a", box: { ...mark, x: 312, y: 312 } }]);
  expect(now).toHaveLength(7);
  // The copies lie half over the options, and are marked.
  await choose(1);
  await press("Delete");
  expect(batches[2]).toEqual([{ op: "delete", id: "a" }]);
  expect(now.map(f => f.id === "t" || f.id.startsWith("n2"))).toEqual([true, true, true, true]);
  expect(document.activeElement?.textContent).toBe("Pages");
});

it("properties that a rule reads stay", async () => {
  locked = [{ parent: "1", id: "a", source: "ordinary", protected: true }];
  now = [group[0], { ...group[1], box: { ...mark, x: 311 } }];
  await mount();
  expect(root.querySelectorAll(".covered")).toHaveLength(2);
  expect(root.textContent).toContain("Overlaps Option (Mina).");
  await choose(0);
  expect([button("Duplicate"), button("Delete"), button("Add an option"), find<HTMLInputElement>("[name=owner]"), find<HTMLInputElement>("[name=value0]")]
    .map(e => e.disabled)).toEqual([true, true, true, true, true]);
  find("[name=required]").click();
  await nextTick();
  await press("Apply the settings");
  expect(batches[0][0]).toMatchObject({ op: "properties", props: { required: true } });
});

it("properties wait together with moves", async () => {
  await mount();
  const { op: _, ...spot } = { op: "place", type: "text", ownerId: "1", documentId: "1", page: 1, box: { ...box, x: 5 } };
  enqueue("a", [{ op: "place", id: "t", ...spot }, { op: "duplicate", id: "t", box }, { op: "duplicate", id: "t", box }]);
  enqueue("a", [{ ...current(text, now), label: "New" }]);
  expect(fields(work("a")!).map(f => [f.id, f.label, f.box.x]).filter(([, , x]) => x !== 300)).toEqual([["t", "New", 5], ["", "Terms", 100], ["", "Terms", 100]]);
  enqueue("a", [{ op: "delete", id: "t" }]);
  expect(fields(work("a")!).some(f => f.id === "t")).toBe(false);
  await flush("a");
  expect(batches[0].map(e => e.op)).toEqual(["place", "duplicate", "duplicate", "properties", "delete"]);
});

it("asks before applying typed settings over newer settings", async () => {
  await mount();
  await choose(0);
  await enter("text", "Mine");
  await choose(1);
  now = [{ ...text, label: "New" }, ...group];
  track(snap("2"));
  await settle();
  await choose(0);
  await press("Apply the settings");
  expect(batches).toEqual([]);
  expect(root.textContent).toContain("“New” changed");
  await press("Apply the settings");
  expect(batches).toHaveLength(1);
});

it("forgets typed settings on every deleted radio", async () => {
  await mount();
  await choose(2);
  await enter("label", "Typed");
  await choose(1);
  await press("Delete");
  expect(changed(work("a")!)).toBe(false);
});

it("uses the shown position until a move", async () => {
  now = [{ ...text, shown: mark }, ...group];
  await mount();
  const first = fields(work("a")!);
  expect(overlaps(first).get(first[0])).toEqual([first[1]]);
  const boxes = root.querySelectorAll<HTMLElement>(".field.covered");
  expect(boxes).toHaveLength(2);
  expect(boxes[0].style.cssText).toBe(boxes[1].style.cssText);
  enqueue("a", [{ op: "place", ...at, id: "t", type: "text", box: { ...box, x: 5 } }]);
  expect(overlaps(fields(work("a")!)).size).toBe(0);
});

it.each(["place", "properties", "duplicate", "delete", "owner"])("rights hide field control %s", async missing => {
  await mount();
  await choose(0);
  const control = () => ({
    place: find("[name=for]"), properties: button("Apply the settings"),
    duplicate: button("Duplicate"), delete: button("Delete"), owner: find("[name=owner]"),
  })[missing];
  expect(control()).toBeTruthy();
  const base = work("a")!.base!;
  base.rights = base.rights.filter(r => r !== missing);
  await nextTick();
  expect(control()).toBeFalsy();
});

it("keeps delete available but hides duplicate for a disabled type", async () => {
  await mount();
  await choose(0);
  work("a")!.base!.fieldTypes = [];
  await nextTick();
  expect(button("Duplicate")).toBeFalsy();
  expect(button("Delete")).toBeTruthy();
});
