// The text view's tree, as the signing API gives it (spec §6). Anything this
// page doesn't know makes the document show its pages instead.

import type { Block, Inline, Reflow } from "../api.ts";
import { t, type Key } from "../strings.ts";

const WITH_INLINES = new Set(["heading", "paragraph"]);
/** What may stand in the document, in a list item and in a cell. */
const FLOW = ["heading", "paragraph", "bulletList", "orderedList", "table", "horizontalRule", "image"];
const WITH_BLOCKS: Record<string, string[]> = {
  bulletList: ["listItem"],
  orderedList: ["listItem"],
  listItem: FLOW,
  table: ["tableRow"],
  tableRow: ["tableHeader", "tableCell"],
  tableHeader: FLOW,
  tableCell: FLOW,
};
const MARKS = new Set(["bold", "italic", "underline"]);
const ALIGN = new Set(["left", "center", "right", "justify"]);
const STYLES = new Set(["1", "a", "A", "i", "I"]);
const LANGUAGE = /^[A-Za-z]{2,8}(-[A-Za-z0-9]{1,8})*$/;
/** Languages written right to left, by their first subtag. */
const RTL = new Set(["ar", "arc", "ckb", "dv", "fa", "he", "iw", "ks", "ku", "ps", "sd", "ug", "ur", "yi"]);

/** The direction of text in `language`, when it is right to left. */
export const direction = (language: string | undefined) =>
  language && RTL.has(language.split("-")[0].toLowerCase()) ? "rtl" : undefined;

const isObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

function inline(node: unknown, fields: Set<string>): boolean {
  if (!isObject(node)) return false;
  if (typeof node.text === "string") {
    return node.marks === undefined ||
      (Array.isArray(node.marks) && node.marks.every(mark => MARKS.has(mark as string)));
  }
  if (node.break === true) return true;
  // A field the page doesn't carry couldn't take a value.
  if (typeof node.field === "string") {
    return fields.has(node.field) && (node.option === undefined || typeof node.option === "string");
  }
  return typeof node.other === "string";
}

const size = (n: unknown) => Number.isInteger(n) && (n as number) >= 1 && (n as number) <= 10000;

/** A picture: its number, a size the server could have written, and its text. */
function picture(node: Record<string, unknown>): boolean {
  return node.content === undefined && node.align === undefined &&
    Number.isInteger(node.ref) && (node.ref as number) >= 0 &&
    size(node.width) && size(node.height) &&
    // Characters, as the server counts them: an emoji is one.
    typeof node.alt === "string" && [...node.alt].length <= 200;
}

function block(node: unknown, fields: Set<string>, allowed: string[]): boolean {
  if (!isObject(node) || typeof node.type !== "string") return false;
  const { type, content } = node;
  if (!allowed.includes(type)) return false;
  if (node.align !== undefined && !ALIGN.has(node.align as string)) return false;
  if (type === "horizontalRule") return content === undefined;
  if (type === "image") return picture(node);
  if (!Array.isArray(content)) return false;
  if (type === "heading" && ![1, 2, 3].includes(node.level as number)) return false;
  for (const span of [node.colspan, node.rowspan]) {
    if (span === undefined) continue;
    const cell = type === "tableCell" || type === "tableHeader";
    if (!cell || !Number.isInteger(span) || (span as number) < 2 || (span as number) > 12) return false;
  }
  if (type === "orderedList") {
    if (node.start !== undefined && !Number.isInteger(node.start)) return false;
    if (node.style !== undefined && !STYLES.has(node.style as string)) return false;
  }
  if (WITH_INLINES.has(type)) return content.every(child => inline(child, fields));
  const children = WITH_BLOCKS[type];
  return !!children && content.every(child => block(child, fields, children));
}

/** The tree, if every node is one this page can show and every field is the signer's. */
export function checked(reflow: unknown, fields: Set<string>): Reflow | undefined {
  if (!isObject(reflow) || !Array.isArray(reflow.blocks)) return;
  if (reflow.language !== undefined && !(typeof reflow.language === "string" && LANGUAGE.test(reflow.language))) return;
  return reflow.blocks.every(child => block(child, fields, FLOW)) ? reflow as unknown as Reflow : undefined;
}

const KINDS: Record<string, Key> = {
  sign: "field.signHere",
  initial: "field.initialHere",
  date: "field.dateSigned",
  name: "field.fullName",
  title: "field.title",
  company: "field.company",
  email: "field.email",
  text: "field.text",
  number: "field.number",
  checkbox: "field.checkbox",
  list: "field.list",
  note: "field.note",
  radio: "field.radioGroup",
};

/** What a field of another signer is called. */
export function otherKind(kind: string): string {
  return t("reflow.other", { kind: t(KINDS[kind] ?? "reflow.field") });
}

export const isBlock = (node: Block | Inline): node is Block => "type" in node;

/** The IDs of the signer's fields in the blocks. */
export function drawn(blocks: (Block | Inline)[], into = new Set<string>()): Set<string> {
  for (const node of blocks) {
    if (isBlock(node)) drawn(node.content ?? [], into);
    else if ("field" in node) into.add(node.field);
  }
  return into;
}
