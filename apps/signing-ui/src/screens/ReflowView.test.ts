import { afterEach, expect, test, vi } from "vitest";
import type { Block, Content, ReflowSettings } from "../api.ts";
import { at, type Answer, field, fill, ID, openApp, opened, pages, press, refused, SESSION, settle } from "../test/server.ts";

afterEach(() => sessionStorage.clear());

const SETTINGS: ReflowSettings = { maxScreenWidth: null, toggle: true, headerLabel: null };

function html(fields = [field("Town"), field("Agree", "checkbox", 200)], settings: Partial<ReflowSettings> = {}): Content {
  const body = pages(fields, 2);
  body.documents[0].name = "order.html";
  body.documents[0].reflow = { ...SETTINGS, ...settings };
  return body;
}

const BLOCKS: Block[] = [
  { type: "heading", level: 1, content: [{ text: "Order" }] },
  { type: "paragraph", align: "center", content: [{ text: "Town: " }, { field: "Town" }, { break: true },
    { text: "loud", marks: ["bold", "italic"] }, { text: "<b>not markup</b><img src=x onerror=alert(1)>" }] },
  { type: "orderedList", start: 3, style: "a", content: [
    { type: "listItem", content: [{ type: "paragraph", content: [{ text: "agree " }, { field: "Agree" }] }] }] },
  { type: "bulletList", content: [{ type: "listItem", content: [{ type: "paragraph", content: [{ other: "sign" }] }] }] },
  { type: "table", content: [{ type: "tableRow", content: [
    { type: "tableHeader", content: [{ type: "paragraph", content: [{ text: "Item" }] }] },
    { type: "tableCell", content: [{ type: "paragraph", content: [{ text: "Chair" }] }] }] },
  { type: "tableRow", content: [
    { type: "tableHeader", content: [{ type: "paragraph", content: [{ text: "Kind" }] }] },
    { type: "tableHeader", content: [{ type: "paragraph", content: [{ text: "Count" }] }] }] },
  { type: "tableRow", content: [
    { type: "tableCell", colspan: 2, content: [{ type: "paragraph", content: [{ text: "Both" }] }] }] },
  { type: "tableRow", content: [
    { type: "tableCell", rowspan: 2, content: [{ type: "paragraph", content: [{ text: "Down" }] }] },
    { type: "tableCell", content: [{ type: "paragraph", content: [{ text: "One" }] }] }] },
  { type: "tableRow", content: [
    { type: "tableCell", content: [{ type: "paragraph", content: [{ text: "Two" }] }] }] }] },
  { type: "horizontalRule" },
];

const tree = (blocks = BLOCKS, settings: Partial<ReflowSettings> = {}) =>
  ({ body: { reflow: { ...SETTINGS, ...settings, blocks } } });

async function open(width: number, content: Content, ...more: Answer[]) {
  vi.stubGlobal("innerWidth", width);
  const app = await openApp("/s/t", opened(at("fields")), { body: content }, ...more);
  await vi.dynamicImportSettled();
  await settle();
  return app;
}

const buttons = (place: HTMLElement) => [...place.querySelectorAll("button")].map(b => b.textContent?.trim());

test("a document from HTML opens as text on a phone, each field in its line", async () => {
  const { place, calls } = await open(390, html(), tree());
  expect(calls[2].path).toBe(`${SESSION}/documents/7/reflow`);
  const text = place.querySelector<HTMLElement>("[data-reflow='7']")!;
  expect(text.querySelector("h2")?.textContent).toBe("order.html");
  expect(text.querySelector("h3")?.textContent).toBe("Order");
  expect(text.querySelector<HTMLElement>("p")!.style.textAlign).toBe("center");
  expect(text.querySelector("b > i")?.textContent ?? text.querySelector("i > b")?.textContent).toBe("loud");
  expect(text.querySelector("ol")?.getAttribute("start")).toBe("3");
  expect(text.querySelector("ol")?.getAttribute("type")).toBe("a");
  expect(text.querySelector("th")?.textContent).toBe("Item");
  // A header beside a cell names its row; once a row had a value, a header
  // in the first column names its row, as in the PDF's tags.
  expect([...text.querySelectorAll("th")].map(th => th.getAttribute("scope"))).toEqual(["row", "row", "col"]);
  expect(text.querySelector("td")?.textContent).toBe("Chair");
  // A merged cell spans its columns.
  expect([...text.querySelectorAll("td")].map(td => td.getAttribute("colspan"))).toEqual([null, "2", null, null, null]);
  expect([...text.querySelectorAll("td")].map(td => td.getAttribute("rowspan"))).toEqual([null, null, "2", null, null]);
  expect(text.querySelector("hr")).toBeTruthy();
  expect(text.querySelector("br")).toBeTruthy();
  // The sender's text stays text.
  expect(text.textContent).toContain("<b>not markup</b><img src=x onerror=alert(1)>");
  expect(text.querySelectorAll("img, b b")).toHaveLength(0);
  // Another signer's field says only what it is.
  expect(text.querySelector(".other")?.textContent).toBe("Field for another signer: Sign");
  // The fields in their lines; the pages of this document are not drawn.
  expect(text.querySelector('[data-field="Town"] input')).toBeTruthy();
  expect(text.querySelector('[data-field="Agree"] input[type=checkbox]')).toBeTruthy();
  expect(place.querySelector("[data-page]")).toBeNull();
  expect(buttons(place)).toContain("Page view of order.html");
});

test("a list field of an HTML source is a drop-down in its line (#116)", async () => {
  const size = { ...field("Size", "list", 200), options: [{ text: "Small", value: "s" }, { text: "Large", value: "l" }] };
  const blocks: Block[] = [{ type: "paragraph", content: [{ text: "Size: " }, { field: "Size" }, { text: " " }, { other: "list" }] }];
  const { place } = await open(390, html([size]), tree(blocks));
  const text = place.querySelector<HTMLElement>("[data-reflow]")!;
  const options = [...text.querySelectorAll('[data-field="Size"] select option')].map(o => o.textContent?.trim());
  expect(options).toEqual(expect.arrayContaining(["Small", "Large"]));
  expect(text.querySelector(".other")?.textContent).toBe("Field for another signer: List");
});

test("a note field of an HTML source shows its text, read-only (#116)", async () => {
  const terms = { ...field("Terms", "note", 200), required: false, locked: true };
  const body = html([terms]);
  body.values.Terms = { value: "Pay in 30 days", seq: 4 };
  const blocks: Block[] = [{ type: "paragraph", content: [{ text: "Terms: " }, { field: "Terms" }, { text: " " }, { other: "note" }] }];
  const { place } = await open(390, body, tree(blocks));
  const text = place.querySelector<HTMLElement>("[data-reflow]")!;
  const shown = text.querySelector('[data-field="Terms"] output');
  expect(shown?.textContent).toContain("Pay in 30 days");
  expect(text.querySelector('[data-field="Terms"] input, [data-field="Terms"] textarea')).toBeNull();
  expect(text.querySelector(".other")?.textContent).toBe("Field for another signer: Note");
});

test("each radio of a group of an HTML source stands in its own line (#116)", async () => {
  const pay = field("Pay", "radioGroup", 200);
  pay.options = ["r1", "r2"];
  pay.places = [{ ...pay.places[0], option: "r1", text: "Card" }, { ...pay.places[0], option: "r2", text: "Bank" }];
  const blocks: Block[] = [{ type: "paragraph", content: [{ field: "Pay", option: "r1" }, { text: " card or " }] },
    { type: "paragraph", content: [{ field: "Pay", option: "r2" }, { text: " bank " }, { other: "radio" }] }];
  const { place, calls } = await open(390, html([pay]), tree(blocks), { status: 204 });
  const text = place.querySelector<HTMLElement>("[data-reflow]")!;
  const radios = [...text.querySelectorAll<HTMLInputElement>('[data-field="Pay"] input[type=radio]')];
  // One radio in each line, both of one group.
  expect(radios.map(r => r.value)).toEqual(["r1", "r2"]);
  expect(radios[0].name).toBe(radios[1].name);
  expect(text.querySelectorAll("p")[1].textContent).toContain("Bank");
  expect(text.querySelector(".other")?.textContent).toBe("Field for another signer: Choice");
  radios[1].click();
  radios[1].dispatchEvent(new Event("blur"));
  await settle();
  expect(calls[3]).toMatchObject({ method: "PUT", path: `${SESSION}/values/Pay`, body: { value: "r2" } });
});

test("one value whichever way the document is shown", async () => {
  const { place, calls } = await open(390, html(), tree(), { status: 204 });
  const town = place.querySelector<HTMLInputElement>('[data-reflow] [data-field="Town"] input')!;
  town.focus();
  await fill(town, "Lyon");
  town.dispatchEvent(new Event("blur"));
  await settle();
  expect(calls[3]).toMatchObject({ method: "PUT", path: `${SESSION}/values/Town`, body: { value: "Lyon" } });
  await press(place, "Page view of order.html");
  expect(place.querySelector("[data-reflow]")).toBeNull();
  expect(place.querySelector<HTMLInputElement>('.sheet [data-field="Town"] input')!.value).toBe("Lyon");
  expect(document.activeElement?.textContent?.trim()).toBe("Text view of order.html");
  await press(place, "Text view of order.html");
  await settle();
  // The tree is read again: the answer may have changed with the fields.
  expect(calls[4].path).toBe(`${SESSION}/documents/7/reflow`);
}, 10_000);

test("wider screens than maxScreenWidth open the pages; the choice lasts for the session", async () => {
  const { place, calls } = await open(390, html(undefined, { maxScreenWidth: 380 }));
  expect(calls).toHaveLength(2);
  expect(place.querySelector("[data-page]")).toBeTruthy();
  serveMore(tree(BLOCKS, { maxScreenWidth: 380 }));
  await press(place, "Text view of order.html");
  await vi.dynamicImportSettled();
  await settle();
  expect(place.querySelector("[data-reflow] input")).toBeTruthy();
  const again = await openApp(location.pathname, { body: at("fields") }, { body: html(undefined, { maxScreenWidth: 380 }) },
    tree(BLOCKS, { maxScreenWidth: 380 }));
  await vi.dynamicImportSettled();
  await settle();
  expect(again.place.querySelector("[data-reflow] input")).toBeTruthy();
});

test("a picture is fetched by its number, at its size, with its text", async () => {
  const { place } = await open(390, html(), tree([
    { type: "paragraph", content: [{ field: "Town" }, { field: "Agree" }] },
    { type: "image", ref: 0, width: 300, height: 200, alt: "Our logo" },
    { type: "table", content: [{ type: "tableRow", content: [
      { type: "tableCell", content: [{ type: "image", ref: 1, width: 6, height: 5, alt: "" }] }] }] },
  ]));
  const text = place.querySelector<HTMLElement>("[data-reflow='7']")!;
  const images = [...text.querySelectorAll("img")];
  expect(images.map(i => [i.getAttribute("src"), i.getAttribute("alt"), i.getAttribute("width"), i.getAttribute("height")]))
    .toEqual([
      [`${SESSION}/documents/7/reflow/images/0`, "Our logo", "300", "200"],
      // Without text it only decorates: an empty alt leaves it out of what is read aloud.
      [`${SESSION}/documents/7/reflow/images/1`, "", "6", "5"],
    ]);
  expect(images.every(i => i.classList.contains("picture"))).toBe(true);
  expect(images.map(i => i.style.aspectRatio)).toEqual(["300 / 200", "6 / 5"]);
});

test("a picture's text is counted in characters", async () => {
  const { place } = await open(390, html(), tree([
    { type: "paragraph", content: [{ field: "Town" }, { field: "Agree" }] },
    { type: "image", ref: 0, width: 3, height: 2, alt: "😀".repeat(200) },
  ]));
  expect(place.querySelector("[data-reflow] img.picture")).not.toBeNull();
});

test("a frame fetches a picture with its secret, and one that fails shows the pages", async () => {
  vi.stubGlobal("innerWidth", 390);
  const create = vi.spyOn(URL, "createObjectURL").mockReturnValue("blob:logo");
  const picture = { type: "image", ref: 0, width: 300, height: 200, alt: "Our logo" } as Block;
  const { place, calls } = await openApp("/signing/view/t",
    { body: { id: ID, secret: "frame-key", state: at("fields") } }, { body: html() },
    tree([{ type: "paragraph", content: [{ field: "Town" }, { field: "Agree" }] }, picture]),
    { body: new Blob(["logo"]) });
  await vi.dynamicImportSettled();
  await settle();
  const call = calls.find(c => c.path.endsWith("/reflow/images/0"));
  expect(call?.headers.get("authorization")).toBe("Bearer frame-key");
  const image = place.querySelector<HTMLImageElement>("[data-reflow] img.picture")!;
  await vi.waitFor(() => expect(image.getAttribute("src")).toBe("blob:logo"));
  image.dispatchEvent(new Event("error"));
  await settle();
  expect(place.querySelector("[data-reflow]")).toBeNull();
  expect(place.querySelector(".sheet")).not.toBeNull();
  create.mockRestore();
});

// Lets the open app's next request be answered too.
function serveMore(answer: { body: unknown }) {
  const before = globalThis.fetch;
  vi.stubGlobal("fetch", (path: string, init?: RequestInit) =>
    path.endsWith("/reflow") ? Promise.resolve(new Response(JSON.stringify(answer.body))) : before(path, init));
}

test("no switch when the sender turned it off", async () => {
  const { place } = await open(390, html(undefined, { toggle: false }), tree(BLOCKS, { toggle: false }));
  expect(place.querySelector("[data-reflow] input")).toBeTruthy();
  expect(buttons(place).some(b => b?.includes("view of"))).toBe(false);
  const wide = await open(1200, html(undefined, { toggle: false, maxScreenWidth: 800 }));
  expect(wide.place.querySelector("[data-page]")).toBeTruthy();
  expect(buttons(wide.place).some(b => b?.includes("view of"))).toBe(false);
});

// Each beside a paragraph with both fields, so only the named fault is there.
const both = (...more: Block[]) => tree([{ type: "paragraph", content: [{ field: "Town" }, { field: "Agree" }] }, ...more]);

test.each([
  ["the server has no text view", refused(404, "")],
  ["a node the page doesn't know", both({ type: "video", content: [] })],
  ["a picture with content", both({ type: "image", ref: 0, width: 3, height: 2, alt: "", content: [] })],
  ["a picture without a number", both({ type: "image", width: 3, height: 2, alt: "" })],
  ["a picture numbered below zero", both({ type: "image", ref: -1, width: 3, height: 2, alt: "" })],
  ["a picture wider than 10000", both({ type: "image", ref: 0, width: 10001, height: 2, alt: "" })],
  ["a picture without a height", both({ type: "image", ref: 0, width: 3, alt: "" })],
  ["a picture without its text", both({ type: "image", ref: 0, width: 3, height: 2 })],
  ["a picture's text of more than 200 characters", both({ type: "image", ref: 0, width: 3, height: 2, alt: "a".repeat(201) })],
  ["a picture with an alignment", both({ type: "image", ref: 0, width: 3, height: 2, alt: "", align: "center" })],
  ["a picture in a paragraph", both({ type: "paragraph", content: [{ type: "image", ref: 0, width: 3, height: 2, alt: "" } as never] })],
  ["a field the page doesn't carry", both({ type: "paragraph", content: [{ field: "Elsewhere" }] })],
  ["a field's option that isn't text", both({ type: "paragraph", content: [{ field: "Town", option: 1 as never }] })],
  ["a field of the signer missing", tree([{ type: "paragraph", content: [{ field: "Town" }] }])],
  ["a heading level out of range", both({ type: "heading", level: 4, content: [] })],
  ["a mark the page doesn't know", both({ type: "paragraph", content: [{ text: "x", marks: ["blink" as "bold"] }] })],
  ["a list item outside a list", both({ type: "listItem", content: [] })],
  ["a span of more than 12 columns", both({ type: "table", content: [{ type: "tableRow", content: [{ type: "tableCell", colspan: 13, content: [] }] }] })],
  ["a span that isn't a whole number", both({ type: "table", content: [{ type: "tableRow", content: [{ type: "tableCell", colspan: 1.5, content: [] }] }] })],
  ["a span between two whole numbers", both({ type: "table", content: [{ type: "tableRow", content: [{ type: "tableCell", colspan: 2.5, content: [] }] }] })],
  ["a span written as text", both({ type: "table", content: [{ type: "tableRow", content: [{ type: "tableCell", colspan: "3" as never, content: [] }] }] })],
  ["a span on a paragraph", both({ type: "paragraph", colspan: 2, content: [] })],
  ["a span of more than 12 rows", both({ type: "table", content: [{ type: "tableRow", content: [{ type: "tableCell", rowspan: 13, content: [] }] }] })],
  ["a row span of one, which is left out", both({ type: "table", content: [{ type: "tableRow", content: [{ type: "tableCell", rowspan: 1, content: [] }] }] })],
  ["a row span on a row", both({ type: "table", content: [{ type: "tableRow", rowspan: 2, content: [] }] })],
])("the pages, without a switch, when %s", async (_, answer) => {
  const { place } = await open(390, html(), answer);
  expect(place.querySelector("[data-reflow]")).toBeNull();
  expect(place.querySelector('.sheet [data-field="Town"] input')).toBeTruthy();
  expect(buttons(place).some(b => b?.includes("view of"))).toBe(false);
});

test.each([
  ["he", "rtl"],
  ["de-CH", null],
])("the text carries its language %s", async (language, dir) => {
  const { place } = await open(390, html(), { body: { reflow: { ...SETTINGS, blocks: BLOCKS, language } } });
  const text = place.querySelector<HTMLElement>("[data-reflow='7'] [lang]")!;
  expect(text.getAttribute("lang")).toBe(language);
  expect(text.getAttribute("dir")).toBe(dir);
  expect(text.querySelector('[data-field="Town"] input')).toBeTruthy();
});

test("the pages when the language isn't a language tag", async () => {
  const { place } = await open(390, html(), { body: { reflow: { ...SETTINGS, blocks: BLOCKS, language: "en\" onclick=\"x" } } });
  expect(place.querySelector("[data-reflow]")).toBeNull();
  expect(place.querySelector('.sheet [data-field="Town"] input')).toBeTruthy();
});

test("Next goes to the next field in the text, Finish ends", async () => {
  const content = html([field("Town"), { ...field("Note", "text", 200), required: false }]);
  const blocks: Block[] = [{ type: "paragraph", content: [{ field: "Town" }, { field: "Note" }] }];
  const { place, calls } = await open(390, content, tree(blocks), { status: 204 }, { body: at("done") });
  await press(place, "Next");
  await settle();
  const town = place.querySelector<HTMLInputElement>('[data-reflow] [data-field="Town"] input')!;
  expect(document.activeElement).toBe(town);
  await fill(town, "Lyon");
  town.dispatchEvent(new Event("blur"));
  await settle();
  await press(place, "Finish");
  await settle();
  expect(calls.at(-1)).toMatchObject({ path: `${SESSION}/finish`, body: { values: { Town: "Lyon" } } });
});

test("a document without a reflow shows its pages beside one that has", async () => {
  const content = html();
  content.documents.push({ ...pages([], 1).documents[0], id: 8, name: "plan.pdf" });
  const { place } = await open(390, content, tree());
  expect(place.querySelector("[data-reflow='7']")).toBeTruthy();
  expect(place.querySelector("[data-page] h2")?.textContent).toContain("plan.pdf");
});

test("a field that gets the focus in the text comes into view", async () => {
  const { place } = await open(390, html(), tree());
  const seen = vi.spyOn(HTMLElement.prototype, "scrollIntoView").mockImplementation(() => {});
  const town = place.querySelector<HTMLInputElement>('[data-reflow] [data-field="Town"] input')!;
  // Vue drops an event stamped in the millisecond its handler was attached
  // (it takes it for the event that drew the handler): let the clock move
  // past the drawing first, as it always has when a person focuses a field.
  const drawn = Date.now();
  await vi.waitFor(() => expect(Date.now()).toBeGreaterThan(drawn));
  town.focus();
  // It centres on a later turn of the event loop: wait for it, not for a time.
  await vi.waitFor(() => expect(seen).toHaveBeenCalledWith({ block: "center" }));
  expect(seen.mock.contexts[0]).toBe(town.closest("[data-field] > span"));
});

test("coming back from simple mode focuses the field once the text is read again", async () => {
  const { place } = await open(390, html(), tree(), tree());
  await press(place, "Simple mode");
  await vi.dynamicImportSettled();
  expect(place.querySelector("[data-reflow]")).toBeNull();
  await press(place, "Page view");
  await vi.dynamicImportSettled();
  await settle();
  const town = place.querySelector<HTMLInputElement>('[data-reflow] [data-field="Town"] input')!;
  expect(town).toBeTruthy();
  expect(document.activeElement).toBe(town);
});

test("coming back from simple mode focuses the field on the pages when the text can't be read", async () => {
  const { place } = await open(390, html(), tree(), { status: 404, body: { error: "not_found" } });
  await press(place, "Simple mode");
  await vi.dynamicImportSettled();
  await press(place, "Page view");
  await vi.dynamicImportSettled();
  await settle();
  expect(place.querySelector("[data-reflow]")).toBeNull();
  const town = place.querySelector<HTMLInputElement>('[data-page] [data-field="Town"] input')!;
  expect(town).toBeTruthy();
  expect(document.activeElement).toBe(town);
});

test("the page's own words keep the page's language inside a contract in another", async () => {
  const { place } = await open(390, html(), { body: { reflow: { ...SETTINGS, blocks: BLOCKS, language: "he" } } });
  const text = place.querySelector<HTMLElement>("[data-reflow='7'] .text")!;
  expect(text.getAttribute("lang")).toBe("he");
  expect(text.getAttribute("dir")).toBe("rtl");
  for (const own of [text.querySelector(".other")!, text.querySelector('[data-field="Town"]')!]) {
    expect(own.getAttribute("lang")).toBe("en");
    expect(own.getAttribute("dir")).toBe("ltr");
  }
});

test("a table wider than the screen takes the focus, with a role and a name", async () => {
  const wide = vi.spyOn(HTMLElement.prototype, "scrollWidth", "get").mockImplementation(function (this: HTMLElement) {
    return this.classList.contains("table") ? 900 : 300;
  });
  const narrow = vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(300);
  try {
    const { place } = await open(390, html(), tree());
    const box = place.querySelector<HTMLElement>("[data-reflow='7'] .table")!;
    expect(box.tabIndex).toBe(0);
    expect(box.getAttribute("role")).toBe("region");
    expect(box.getAttribute("aria-label")).toBe("Table, scrolls sideways");
    // Once it fits, it is no stop for the keyboard.
    wide.mockReturnValue(300);
    dispatchEvent(new Event("resize"));
    expect(box.hasAttribute("tabindex")).toBe(false);
    expect(box.hasAttribute("role")).toBe(false);
  } finally {
    wide.mockRestore();
    narrow.mockRestore();
  }
});

const cell = (type: string, text: string, more: Partial<Block> = {}): Block =>
  ({ type, ...more, content: [{ type: "paragraph", content: [{ text }] }] });
const row = (...cells: Block[]): Block => ({ type: "tableRow", content: cells });

test.each([
  ["a row of headers names the columns", [
    row(cell("tableHeader", "Item"), cell("tableHeader", "Count")),
    row(cell("tableCell", "Chair"), cell("tableCell", "2"))], ["col", "col"]],
  ["a header spanning down beside values names its row", [
    row(cell("tableHeader", "Seats", { rowspan: 2 }), cell("tableHeader", "Count")),
    row(cell("tableCell", "2"))], ["row", "col"]],
  ["headers spanning only header rows name their columns", [
    row(cell("tableHeader", "Seats", { rowspan: 2 }), cell("tableHeader", "Count")),
    row(cell("tableHeader", "Each")),
    row(cell("tableHeader", "Chair"), cell("tableCell", "2"))], ["col", "col", "col", "row"]],
  ["a header after the first column of a value row names its column", [
    row(cell("tableCell", "Chair"), cell("tableHeader", "Count"))], ["col"]],
  ["a header below a cell spanning down is in the second column", [
    row(cell("tableCell", "Chair", { rowspan: 2 }), cell("tableCell", "2")),
    row(cell("tableHeader", "Count"))], ["col"]],
] as [string, Block[], string[]][])("%s, as the PDF's tags say", async (_, rows, scopes) => {
  const { place } = await open(390, html(), both({ type: "table", content: rows }));
  const text = place.querySelector<HTMLElement>("[data-reflow='7']")!;
  expect([...text.querySelectorAll("th")].map(th => th.getAttribute("scope"))).toEqual(scopes);
});

test("a table that fits is no stop for the keyboard", async () => {
  const { place } = await open(390, html(), tree());
  const box = place.querySelector<HTMLElement>("[data-reflow='7'] .table")!;
  expect(box.hasAttribute("tabindex")).toBe(false);
  expect(box.hasAttribute("role")).toBe(false);
});
