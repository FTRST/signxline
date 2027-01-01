// Documents and answers for the tests.
import type { DocumentField, DocumentView, FieldValue, PageSize, Placed, Rect } from "../api";

type Kind<K extends DocumentField["kind"]> = Extract<DocumentField, { kind: K }>;

export const PAGE: PageSize = { width: 600, height: 800, rotation: 0 };

const common = { page: 1, readOnly: false, required: false, unusable: false };

function at(y: number): Rect {
  return { x: 50, y, width: 200, height: 20 };
}

export function textField(name: string, change: Partial<Kind<"text">> = {}): Kind<"text"> {
  const own = { group: `=${name}`, bounds: at(100), kind: "text" } as const;
  return { ...common, ...own, multiline: false, maxLength: null, ...change };
}

export function checkBox(name: string, change: Partial<Kind<"checkBox">> = {}): Kind<"checkBox"> {
  const own = { group: `=${name}`, bounds: at(200), kind: "checkBox" } as const;
  return { ...common, ...own, onState: "Yes", ...change };
}

export function radio(name: string, onState: string, y = 300): Kind<"radio"> {
  return { ...common, group: `=${name}`, bounds: at(y), kind: "radio", onState };
}

export function choice(name: string, change: Partial<Kind<"choice">> = {}): Kind<"choice"> {
  const own = { group: `=${name}`, bounds: at(400), kind: "choice" } as const;
  const options = [
    { export: "r", display: "Red" },
    { export: "g", display: "Green" },
  ];
  return { ...common, ...own, options, combo: true, multiSelect: false, ...change };
}

export function signatureField(name: string): Kind<"signature"> {
  return { ...common, group: `=${name}`, bounds: at(500), kind: "signature" };
}

function emptyValue({ kind }: DocumentField): FieldValue {
  if (kind === "text") return { kind, value: "" };
  if (kind === "choice") return { kind, value: null };
  if (kind === "signature") return { kind, value: false };
  return { kind: "button", value: null };
}

// An open document. Fields without a value in `values` are empty.
export function openView(
  fields: DocumentField[] = [],
  values: Record<string, FieldValue> = {},
  change: Partial<DocumentView> & { placed?: Placed[] } = {},
): DocumentView {
  const { placed = [], ...rest } = change;
  const empty = Object.fromEntries(fields.map((field) => [field.group, emptyValue(field)]));
  return {
    id: 1,
    name: "Contract.pdf",
    pages: [PAGE],
    fields,
    values: { fields: { ...empty, ...values }, placed },
    unsaved: false,
    unsavedEntries: false,
    hasSignature: false,
    hasInitials: false,
    ...rest,
  };
}

export function textValue(value: string): FieldValue {
  return { kind: "text", value };
}

// An answer that comes when the test says so.
export function later<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

// As when the person types this into an input.
export function enter(input: HTMLInputElement | HTMLTextAreaElement, value: string) {
  input.value = value;
  input.dispatchEvent(new Event("input", { bubbles: true }));
}
