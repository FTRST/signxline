import type { Notice } from "./api";

const numbers = new Intl.NumberFormat();

export const labels = { setBrand: "Brand", setSubject: "Subject", setMessage: "Message", addFile: "Added file",
  orderFiles: "Order of the files", replaceFile: "Replaced file", removeFile: "Removed file",
  person: "Person", removePerson: "Removed person", notices: "Reminders and deadline", place: "Field",
  properties: "Settings of a field", duplicate: "Copied field", delete: "Deleted field" };

export const kinds = { signHere: "Signature", initialHere: "Initials", dateSigned: "Date signed", fullName: "Full name",
  firstName: "First name", lastName: "Last name", emailAddress: "Email address", company: "Company", title: "Title",
  text: "Text", email: "Email", number: "Whole or decimal number", numerical: "Amount", date: "Date", note: "Note", checkbox: "Checkbox",
  radio: "Option", radioGroup: "Options", list: "List" };
const inches = new Intl.NumberFormat(undefined, { minimumFractionDigits: 2, maximumFractionDigits: 2 });
export const place = {
  size: (w: number, h: number) => `${inches.format(w / 72)} × ${inches.format(h / 72)} in`,
  at: (x: number, y: number) => `${inches.format(x / 72)} in from the left, ${inches.format(y / 72)} in from the top`,
  page: (n: number) => `Page ${numbers.format(n)}`,
};

const days = (n: number) => message("days", "en", n);
export const notices = {
  remind: (delay: number, repeat: number) => repeat
    ? `First reminder after ${days(delay)}, then every ${days(repeat)}.` : `One reminder after ${days(delay)}.`,
  quiet: "No reminders.",
  expire: (after: number) => `Expires ${days(after)} after it is sent.`,
  warn: (before: number) => `Warning ${days(before)} before that.`,
  unwarned: "No warning before that.", endless: "Never expires.",
};
/** What a notice means in effect. */
export function effect(of: Notice, installed: Notice) {
  const shown = of.defaults ? installed : of;
  const expiry = of.defaults || !of.expire ? installed : of;
  return [
    shown.remind ? notices.remind(shown.delay, shown.repeat) : notices.quiet,
    ...expiry.days ? [notices.expire(expiry.days), expiry.warn ? notices.warn(expiry.warn) : notices.unwarned] : [notices.endless],
  ];
}

export const codeError = "Enter a code that meets this account’s access code requirements. Ask your administrator for the format.";
export const disabledField = "This document contains a form field type disabled by your account administrator.";

export const en = {
  settingsUnsure: "The last change may already have been made. Load the list again to check.",
  ends: {
    done: "Done. You can close this page.",
    over: "This visit has ended. Go back to the application and open it again.",
    unknown: "This page can't be opened here. Its link works once, and the browser has to accept a cookie. "
      + "Go back to the application and ask for a fresh link. If the page was inside another one, open the link in a tab of its own.",
  },
  abandon: "Discard your unsaved changes?",
  exits: { continue: "Continue", back: "Back", save: "Save and leave", cancel: "Cancel", return: "Return to application" },
  unsaved: "Your last changes couldn't be saved.",
  exitFailed: "That didn't work. Nothing was lost. Try again.",
  ending: (at: string) => `Without a change this visit ends at ${at}.`, stay: "Stay",
  move: "Move to the recycle bin", restore: "Restore", purge: "Eligible for permanent deletion from",
  stop: "Signing stops for everybody and can't be started again.",
  title: "Envelopes", skip: "Skip to envelopes", loading: "Loading…",
  empty: "No envelopes on this page.", noAccount: "No account selected.",
  signedOut: "Signed out.", failed: "Unable to load your envelopes.", login: "Sign in",
  unavailable: "The server could not be reached.", logoutFailed: "Sign-out failed.", retry: "Retry sign-out", signingOut: "Signing out…",
  owner: "Owner", status: "Status", untitled: "Untitled envelope",
  nextPeople: "Waiting for", none: "Nobody", changed: "Last change",
  filters: "Filters", folder: "Folder", all: "All", apply: "Apply", clear: "Clear filters",
  from: "From (UTC, inclusive)", to: "Before (UTC, exclusive)",
  previous: "Previous", next: "Next", refresh: "Refresh",
  folderError: "Could not load folders.", listError: "Could not load envelopes.", retryLoad: "Retry",
  folders: { draft: "Drafts", inbox: "Inbox", sentitems: "Sent items", recyclebin: "Recycle bin" },
  statuses: { created: "Draft", sent: "Sent", delivered: "Delivered", completed: "Completed",
    declined: "Declined", voided: "Voided" },
  days: { one: "{count} day", other: "{count} days" },
  results: { one: "Page {page} of results for {count} envelope.", other: "Page {page} of results for {count} envelopes." },
  count: (page: number, total: number) => message("results", "en", total).replace("{page}", numbers.format(page)),
};

const catalogues = new Map([["en", en]]);
const plurals = new Intl.PluralRules("en");

export function message(key: string, locale: string, count?: number): string {
  const catalogue = catalogues.get(locale) ?? en;
  if (!Object.hasOwn(catalogue, key)) return key;
  const entry = catalogue[key as keyof typeof en];
  if (typeof entry === "string") return entry;
  if (count === undefined || !("other" in entry)) return key;
  const pattern = plurals.select(count) === "one" ? entry.one : entry.other;
  return pattern.replace("{count}", numbers.format(count));
}

export const invitations = { email: "Email", text: "Text", both: "Email and text", whatsapp: "WhatsApp", bothWhatsapp: "Email and WhatsApp" };
export const checks = { none: "No phone check", text: "Code by text", call: "Code by call or text" };
export function details(p: import("./api").Person) {
  return [invitations[p.delivery ?? "email"], p.number, p.check ?? checks.none].filter(Boolean).join(" · ");
}
