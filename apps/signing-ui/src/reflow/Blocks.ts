// Draws the text view's tree with elements, never as markup: a sender's text
// is always text here. Headings start below the document's own heading.

import { h, type FunctionalComponent, type Slot, type VNode } from "vue";
import type { Block, Inline } from "../api.ts";
import Picture from "./Picture.vue";
import { isBlock, otherKind } from "./tree.ts";

const TAGS: Record<string, string> = {
  paragraph: "p",
  bulletList: "ul",
  orderedList: "ol",
  listItem: "li",
  tableRow: "tr",
  tableHeader: "th",
  tableCell: "td",
};

/** The page's own words sit in the contract's language: mark them with the page's (WCAG 3.1.2). */
function own(): { lang: string; dir: string } {
  const root = document.documentElement;
  return { lang: root.lang || "en", dir: root.dir || "ltr" };
}

function inline(node: Inline, field: Slot | undefined): VNode | string {
  if ("text" in node) {
    let out: VNode | string = node.text;
    for (const mark of node.marks ?? []) {
      out = h(mark === "bold" ? "b" : mark === "italic" ? "i" : "u", [out]);
    }
    return out;
  }
  if ("break" in node) return h("br");
  if ("field" in node) {
    return h("span", { class: "spot", "data-field": node.field, ...own() }, field?.({ id: node.field, option: node.option }));
  }
  return h("span", { class: "other", ...own() }, otherKind(node.other));
}

type Scope = "col" | "row";

// What each header cell of a table names, by row and place in the row, as
// the PDF layout tags it: rows joined by cells spanning them go together;
// while every cell of the rows so far is a header, headers name their
// columns; below them a header in the first column names its row, and any
// other its column.
function scopes(rows: (Block | Inline)[]): Scope[][] {
  const cells = rows.map(row => (isBlock(row) ? row.content ?? [] : []).filter(isBlock));
  // How many more rows each column stays covered from above.
  const coming: number[] = [];
  const placed = cells.map(row => {
    let at = 0;
    const mine = row.map(cell => {
      while ((coming[at] ?? 0) > 0) at++;
      const column = at;
      const across = cell.colspan ?? 1;
      for (let c = at; c < at + across; c++) coming[c] = cell.rowspan ?? 1;
      at += across;
      return column;
    });
    for (let c = 0; c < coming.length; c++) coming[c] = Math.max(0, (coming[c] ?? 0) - 1);
    return mine;
  });
  const out: Scope[][] = cells.map(row => row.map(() => "col"));
  let head = true;
  for (let first = 0; first < cells.length;) {
    let last = first + 1;
    for (let r = first; r < last; r++) {
      for (const cell of cells[r]) last = Math.min(cells.length, Math.max(last, r + (cell.rowspan ?? 1)));
    }
    for (let r = first; r < last; r++) head &&= cells[r].every(cell => cell.type === "tableHeader");
    for (let r = first; r < last; r++) {
      out[r] = placed[r].map(column => (head || column > 0 ? "col" : "row"));
    }
    first = last;
  }
  return out;
}

function block(node: Block, field: Slot | undefined, document: number, scope: Scope = "col"): VNode {
  const style = node.align ? { textAlign: node.align } : undefined;
  const children = () => (node.content ?? []).map(child =>
    isBlock(child) ? block(child, field, document) : inline(child, field));
  switch (node.type) {
    case "heading":
      return h(`h${(node.level ?? 1) + 2}`, { style }, children());
    case "horizontalRule":
      return h("hr");
    // Only the bytes the server wrote again, from its own address; an empty
    // alt leaves a picture that only decorates out of what is read aloud.
    case "image":
      return h(Picture, {
        document, n: node.ref ?? 0,
        alt: node.alt ?? "", width: node.width, height: node.height,
        // As on the pages, also where the sender asked for another shape than the picture's own.
        style: { aspectRatio: `${node.width} / ${node.height}` },
      });
    case "table": {
      const rows = node.content ?? [];
      const scope = scopes(rows);
      return h("div", { class: "table" }, [h("table", [h("tbody", rows.map((row, r) =>
        isBlock(row) ? tableRow(row, scope[r], field, document) : inline(row, field)))])]);
    }
    case "tableHeader":
      return h("th", { scope, colspan: node.colspan, rowspan: node.rowspan }, children());
    case "tableCell":
      return h("td", { style, colspan: node.colspan, rowspan: node.rowspan }, children());
    case "orderedList":
      return h("ol", { start: node.start, type: node.style }, children());
    default:
      return h(TAGS[node.type], { style }, children());
  }
}

function tableRow(row: Block, scope: Scope[], field: Slot | undefined, document: number): VNode {
  let n = 0;
  return h("tr", { style: row.align ? { textAlign: row.align } : undefined }, (row.content ?? []).map(child =>
    isBlock(child) ? block(child, field, document, scope[n++]) : inline(child, field)));
}

/** The blocks of `document`; the slot `field` draws a field of the signer by its ID. */
const Blocks: FunctionalComponent<{ blocks: Block[]; document: number }> = (props, { slots }) =>
  props.blocks.map(node => block(node, slots.field, props.document));
Blocks.props = ["blocks", "document"];
export default Blocks;
