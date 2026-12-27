import type { Box } from "../../page-layout/index.ts";
import type { Choice, FieldInfo, PropertiesEdit } from "./api";

export const fonts = ["Arial", "ArialNarrow", "Calibri", "CourierNew", "Garamond", "Georgia", "Helvetica", "LucidaConsole",
  "MSGothic", "MSMincho", "OCR-A", "Tahoma", "TimesNewRoman", "Trebuchet", "Verdana"];
export const sizes = [7, 8, 9, 10, 11, 12, 14, 16, 18, 20, 22, 24, 26, 28, 36, 48, 72];
/** The side of an option's mark. */
export const mark = 12;

const drawn = ["font", "size"];
const typed = ["required", "text", ...drawn];
const known: Record<string, string[]> = {
  signHere: ["required", "scale"], initialHere: ["required", "scale"],
  dateSigned: drawn, fullName: drawn, firstName: drawn, lastName: drawn, emailAddress: drawn,
  company: ["required", ...drawn], title: ["required", ...drawn],
  text: typed, email: typed, number: typed, date: typed, note: ["text", ...drawn],
  numerical: ["required", "decimal", "lower", "upper", ...drawn],
  checkbox: ["required", "checked"], radio: ["required", "options"], list: ["required", "options", ...drawn],
};
/** The names of the properties that a field of this type has. */
export function applicable(type: string): string[] {
  return Object.hasOwn(known, type) ? known[type] : [];
}

export function groupOf(field: FieldInfo, all: FieldInfo[]): FieldInfo[] {
  return field.groupId ? all.filter(f => f.groupId === field.groupId) : [field];
}

/** What is set now, as an edit that changes nothing. An option stands for its group. */
export function current(field: FieldInfo, all: FieldInfo[]): PropertiesEdit {
  const { id, ownerId, label } = field;
  if (!field.groupId) return { op: "properties", id, ownerId, label, props: field.props };
  const group = groupOf(field, all);
  const options = group.map(f => ({ ...f.props.options![0], ...f.id ? { id: f.id } : { box: f.box } }));
  return { op: "properties", id, ownerId, label, props: { required: group.some(f => f.props.required), options } };
}

/** The fields after such an edit. */
export function changed(all: FieldInfo[], edit: PropertiesEdit): FieldInfo[] {
  const field = all.find(f => f.id === edit.id);
  if (!field) return all;
  const { ownerId, label, props } = edit;
  if (!field.groupId) return all.map(f => f === field ? { ...f, ownerId, label: label || f.type, props } : f);
  const own = ({ id: _, box: __, ...option }: Choice) => ({ required: props.required, options: [option] });
  const kept = new Map(props.options?.filter(o => o.id).map(o => [o.id, o]));
  return [...all.flatMap(f => f.groupId !== field.groupId ? [f]
    : kept.has(f.id) ? [{ ...f, ownerId, label, props: own(kept.get(f.id)!) }] : []),
  ...(props.options ?? []).filter(o => o.box).map(o => ({ ...field, shown: undefined, id: "", ownerId, label, box: o.box!, props: own(o) }))];
}

/** In an order that doesn't depend on how it was put together. */
export function same(a: PropertiesEdit, b: PropertiesEdit): boolean {
  const plain = ({ id: _, props: { options, ...rest }, ...edit }: PropertiesEdit) => JSON.stringify([edit.ownerId, edit.label,
    Object.entries(rest).filter(([, v]) => v !== undefined && v !== "").sort(([x], [y]) => x < y ? -1 : 1),
    options?.map(o => [o.id, o.name, o.value, o.selected, o.box])]);
  return plain(a) === plain(b);
}

/** Like `-12.50`, with at most two decimals for an amount. */
const amount = /^-?\d+(\.\d{1,2})?$/;
const cents = (text: string) => Math.round(Number(text) * 100);
const most = 99_999_999_999;
export type Problem = "scale" | "email" | "number" | "date" | "amount" | "bounds" | "group" | "options" | "names" | "defaults" | "long";

/** What is wrong with the settings, or nothing. The server checks them again. */
export function problem(type: string, { label, props: p }: Pick<PropertiesEdit, "label" | "props">): Problem | undefined {
  const text = p.text ?? "";
  if ([...label].length > 500 || new TextEncoder().encode(text).length > 4000) return "long";
  if (p.scale !== undefined && !(p.scale >= 0.5 && p.scale <= 2)) return "scale";
  if (text && type === "email" && !/^[^\s@]+@[^\s@]+$/.test(text)) return "email";
  if (text && type === "number" && !/^-?\d+(\.\d+)?$/.test(text)) return "number";
  if (text && type === "date" && !isDate(text)) return "date";
  if (type === "numerical") {
    const given = [p.lower, p.decimal, p.upper].filter(v => v !== undefined && v !== "") as string[];
    if (!given.every(v => amount.test(v) && Math.abs(cents(v)) <= most)) return "amount";
    if (given.some((v, i) => i > 0 && cents(v) < cents(given[i - 1]))) return "bounds";
  }
  if (type === "radio" && !label.trim()) return "group";
  if (!p.options) return;
  if (!p.options.length) return "options";
  if (type === "list" ? p.options.some(o => !o.name?.trim())
    : p.options.some(o => !o.value.trim()) || new Set(p.options.map(o => o.value)).size < p.options.length) return "names";
  if (p.options.filter(o => o.selected).length > 1) return "defaults";
}

/** A day of the calendar as `MM/dd/yyyy`. */
export function isDate(text: string): boolean {
  const [, month, day, year] = (/^(\d\d)\/(\d\d)\/(\d{4})$/.exec(text) ?? []).map(Number);
  if (!year) return false;
  const at = new Date(0);
  at.setUTCFullYear(year, month - 1, day);
  return at.getUTCMonth() === month - 1 && at.getUTCDate() === day;
}

/** A place for one more option: below the last one, or above the first, or nowhere. */
export function below(boxes: Box[], page: { height: number }): Box | undefined {
  if (!boxes.length) return;
  const last = boxes.reduce((a, b) => b.y > a.y ? b : a);
  const first = boxes.reduce((a, b) => b.y < a.y ? b : a);
  const y = last.y + 3 * mark <= page.height ? last.y + 2 * mark : first.y - 2 * mark;
  return y < 0 ? undefined : { x: last.x, y, width: mark, height: mark };
}

/** A place for a copy near the field, wholly on the page. */
export function beside(box: Box, page: { width: number; height: number }): Box | undefined {
  const steps = [[12, 12], [-12, 12], [12, -12], [-12, -12], [0, 0]];
  return steps.map(([x, y]) => ({ ...box, x: box.x + x, y: box.y + y }))
    .find(b => b.x >= 0 && b.y >= 0 && b.x + b.width <= page.width && b.y + b.height <= page.height);
}

/** The fields that cover a part of another one, with those they cover. */
export function overlaps(fields: FieldInfo[]): Map<FieldInfo, FieldInfo[]> {
  const found = new Map<FieldInfo, FieldInfo[]>();
  const note = (a: FieldInfo, b: FieldInfo) => { found.set(a, [...found.get(a) ?? [], b]); };
  const place = (f: FieldInfo) => f.documentId + "/" + f.page;
  const box = (f: FieldInfo) => f.shown ?? f.box;
  const all = [...fields].sort((a, b) => box(a).y - box(b).y);
  all.forEach((a, i) => {
    for (const b of all.slice(i + 1)) {
      if (box(b).y >= box(a).y + box(a).height) break;
      if (place(a) !== place(b) || box(a).x >= box(b).x + box(b).width || box(b).x >= box(a).x + box(a).width) continue;
      note(a, b);
      note(b, a);
    }
  });
  return found;
}
