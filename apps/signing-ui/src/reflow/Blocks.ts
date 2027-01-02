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

// A header cell names its column in a row of header cells only; beside
// other cells it names its row, as the PDF layout tags it.
function block(node: Block, field: Slot | undefined, document: number, scope = "col"): VNode {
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
    case "table":
      return h("div", { class: "table" }, [h("table", [h("tbody", children())])]);
    case "tableRow": {
      const cells = node.content ?? [];
      const inner = cells.every(c => isBlock(c) && c.type === "tableHeader") ? "col" : "row";
      return h("tr", { style }, cells.map(child =>
        isBlock(child) ? block(child, field, document, inner) : inline(child, field)));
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

/** The blocks of `document`; the slot `field` draws a field of the signer by its ID. */
const Blocks: FunctionalComponent<{ blocks: Block[]; document: number }> = (props, { slots }) =>
  props.blocks.map(node => block(node, slots.field, props.document));
Blocks.props = ["blocks", "document"];
export default Blocks;
