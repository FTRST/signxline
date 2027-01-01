// The app's commands, one function for each. Only this file imports
// @tauri-apps/api. The Rust side is src-tauri/src/commands.rs.
import { Channel, invoke } from "@tauri-apps/api/core";
import type {
  ConnectionState,
  EnvelopeView,
  SendEntries,
  SendOutcome,
  SendView,
  SentPage,
} from "./server/types";

export interface AppInfo {
  version: string;
  platform: "linux" | "macos" | "windows";
  updates: "inPlace" | "notice" | "off";
}

export interface Settings {
  autoCheck: boolean;
}

export interface UpdateInfo {
  version: string;
  // Not signed, so it may only be shown as plain text.
  notes: string | null;
}

// What check_for_update and install_update throw.
export type UpdateError =
  | {
      kind:
        | "offline"
        | "badSignature"
        | "tooLarge"
        | "insecure"
        | "busy"
        | "installFailed"
        | "other";
    }
  // The old app is at this path now.
  | { kind: "appMoved"; path: string };

export type UpdateState =
  | { state: "idle" }
  | { state: "checking" }
  | ({ state: "available" } & UpdateInfo)
  // null if the size isn't known.
  | { state: "downloading"; percent: number | null }
  | { state: "installing" }
  | { state: "failed"; error: UpdateError }
  | { state: "unfinished" };

// In points of 1/72 inch from the top left corner of the page as it is shown.
export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface PageSize {
  width: number;
  height: number;
  // 0, 90, 180 or 270 degrees clockwise. The width and the height include it.
  rotation: number;
}

// A field at one of its places. All places of one group have one value.
export type DocumentField = {
  group: string;
  // Starts at 1.
  page: number;
  bounds: Rect;
  readOnly: boolean;
  required: boolean;
  // The value is still that of the file, but it can't be drawn, or it can mean several
  // options of a list. It must be changed or cleared.
  unusable: boolean;
} & (
  | { kind: "text"; multiline: boolean; maxLength: number | null }
  | { kind: "checkBox"; onState: string }
  | { kind: "radio"; onState: string }
  | {
      kind: "choice";
      options: { export: string; display: string }[];
      combo: boolean;
      multiSelect: boolean;
    }
  | { kind: "signature" }
);

export type FieldValue =
  | { kind: "text"; value: string }
  // The onState of the buttons that are on, for check boxes and radio buttons.
  | { kind: "button"; value: string | null }
  // The export value of an option. "" is one without a text, which counts as no choice.
  | { kind: "choice"; value: string | null }
  // Whether the signature is drawn there.
  | { kind: "signature"; value: boolean };

// An item that the user placed.
export interface Placed {
  // Starts at 1.
  page: number;
  rect: Rect;
  kind: { text: { value: string; multiline: boolean } } | "check" | "signature" | "initials";
}

export interface Values {
  // By group. Every group must be there.
  fields: Record<string, FieldValue>;
  placed: Placed[];
}

export interface DocumentView {
  // Another number for each document that is opened.
  id: number;
  // Without its folder.
  name: string;
  pages: PageSize[];
  fields: DocumentField[];
  values: Values;
  // Whether a copy would have more than the last one.
  unsaved: boolean;
  // Whether there are entries for sending that weren't sent.
  unsavedEntries: boolean;
  hasSignature: boolean;
  hasInitials: boolean;
}

// What open_document, open_dropped, page_image, set_values and set_signature throw.
export interface DocumentError {
  kind:
    | "password"
    | "signed"
    | "damaged"
    | "tooLarge"
    | "tooComplex"
    | "layers"
    | "cannotDraw"
    | "unreadable"
    | "crashed"
    | "noDocument"
    | "refused"
    // An update is replacing the app, which then starts again.
    | "updating";
}

// What save_copy throws.
export type SaveError =
  | {
      kind:
        | "noDocument"
        // An update is replacing the app, which then starts again.
        | "updating"
        // A copy is being written already.
        | "saving"
        // The app refused the last values, or they came during an update. So the
        // copy would lack them.
        | "refused"
        | "tooLarge"
        | "tooComplex"
        | "crashed"
        // The user chose the original, or a file that is being opened. Neither is replaced.
        | "isOriginal"
        // The user chose a file in which the app keeps the seal key.
        | "isKeyFile"
        | "unwritable"
        // The copy couldn't be sealed, or a check found that more than the seal
        // changed.
        | "badSeal";
    }
  // The seal key can't be used. "io" is not about the passphrase, which was right or
  // not reached: the key's files can't be read or written.
  | { kind: "sealKey"; error: KeyError }
  // It is used, but there is none: never made, or the last one was refused or
  // came during an update.
  | { kind: "noImage"; which: "signature" | "initials" }
  // This can't be drawn: the group of a field, or an index in `Values.placed`.
  | { kind: "unusable"; field: string }
  | { kind: "unusable"; placed: number };

export type SaveOutcome = "saved" | "cancelled";

// The personal seal key, as its certificate says.
export interface SealKeyInfo {
  subject: string;
  issuer: string;
  // As in "2027-01-15T08:00:00Z".
  notAfter: string;
  // Nobody else vouches for the name.
  selfSigned: boolean;
}

// What the five commands for the seal key throw, and save_copy as part of its own.
export interface KeyError {
  kind:
    | "noKey"
    // Also a PKCS#12 file that is damaged, or protected in a way that the app can't
    // read: it can't tell these apart.
    | "wrongPassphrase"
    // Fewer than 10 characters.
    | "tooShort"
    // It has a control character, or one that a key file can't take, such as an
    // emoji.
    | "badPassphrase"
    | "badName"
    | "badEmail"
    | "expired"
    | "notYetValid"
    | "rsaNotSupported"
    | "unusable"
    // Only from save_copy: what seal_key said before wasn't about this key, or it couldn't
    // read the certificate. It is right now, so the user has to agree again.
    | "otherCertificate"
    // The user chose the file in which the app itself keeps the key.
    | "isOwnFile"
    // The user chose the file of the document that is open or being opened.
    | "isOriginal"
    | "io";
}

export type KeyOutcome = "done" | "cancelled" | "noKey";

export type OpenOutcome =
  | "opened"
  | "cancelled"
  | "unsaved"
  // Only from openDropped: the token is of no file any more.
  | "gone";

export type CloseOutcome = "closed" | "unsaved" | "saving";

export type Notice =
  // The user wants to end the app, and there is unsaved work or a copy is being saved.
  | { kind: "closeAsked" }
  // A file came from the file manager, from a second start of the app, or was dropped
  // on the window. The page calls openDropped with the token.
  | { kind: "arrived"; token: string };

export function pageReady(): Promise<void> {
  return invoke("page_ready");
}

function pageError(text: string): Promise<void> {
  return invoke("page_error", { text });
}

export function appInfo(): Promise<AppInfo> {
  return invoke("app_info");
}

export function getSettings(): Promise<Settings> {
  return invoke("get_settings");
}

export function setAutoCheck(enabled: boolean): Promise<void> {
  return invoke("set_auto_check", { enabled });
}

export function checkForUpdate(): Promise<UpdateInfo | null> {
  return invoke("check_for_update");
}

export function getUpdateState(): Promise<UpdateState> {
  return invoke("get_update_state");
}

// Installs the update that was shown last, if it is `version`, the one the user
// agreed to; the app refuses any other. The app restarts when it is done.
export function installUpdate(version: string): Promise<void> {
  return invoke("install_update", { version });
}

export function openDownloadPage(): Promise<void> {
  return invoke("open_download_page");
}

// The licence texts of everything in the app. null means a build without the
// file: only a package has it.
export function licences(): Promise<string | null> {
  return invoke("licences");
}

// Shows the system's dialog. "unsaved" means that there is unsaved work, which
// closeDocument(true) gives up.
export function openDocument(): Promise<OpenOutcome> {
  return invoke("open_document");
}

// Opens the file of the notice "arrived". On "unsaved", the page asks the user. The
// token still works then: after closeDocument(true), the page calls this again. The
// same goes for the error "updating", once the update has failed. After any other answer
// the token is used up. "gone" means that it was before, or that too many files came
// after this one: there is nothing to open, and nothing to ask.
export function openDropped(token: string): Promise<OpenOutcome> {
  return invoke("open_dropped", { token });
}

// null if no document is open.
export function getDocument(): Promise<DocumentView | null> {
  return invoke("document");
}

// A PNG of a page, this many pixels wide. Pages start at 1. `document` is the id
// of the view that the page belongs to.
export function pageImage(document: number, page: number, width: number): Promise<ArrayBuffer> {
  return invoke("page_image", { document, page, width });
}

// `document` is the id of the view that the values belong to. Values that are
// refused aren't kept, and the document counts as unsaved. The same goes for other
// values than before that come during an update ("updating").
export function setValues(document: number, values: Values): Promise<void> {
  return invoke("set_values", { document, values });
}

// The app keeps the image until it ends. At most 4 MiB. One that is refused isn't
// kept, and neither is the one before. The same goes for another image than before
// that comes during an update ("updating").
export function setSignature(which: "signature" | "initials", png: Uint8Array): Promise<void> {
  return invoke("set_signature", { which, png: Array.from(png) });
}

// Builds a copy and shows the system's dialog. `document` is the id of the view.
// Only called once the last setValues and setSignature have answered: the copy has
// what the app has.
// What the user does meanwhile isn't in the copy, and stays unsaved.
// With `seal`, the copy is sealed with the seal key, and `passphrase` is that of the
// key: null is a wrong one. Without `seal`, it isn't used.
export function saveCopy(
  document: number,
  seal: boolean,
  passphrase: string | null,
): Promise<SaveOutcome> {
  return invoke("save_copy", { document, seal, passphrase });
}

// null if there is no seal key. It throws "unusable" if there is one that the app
// can't describe, which can still be replaced or deleted.
export function sealKey(): Promise<SealKeyInfo | null> {
  return invoke("seal_key");
}

// Makes a seal key with a certificate of its own. It replaces the one before.
export function makeSealKey(name: string, email: string | null, passphrase: string): Promise<void> {
  return invoke("make_seal_key", { name, email, passphrase });
}

// Shows the system's dialog. The key replaces the one before. `filePassword` is
// that of the file, which a PEM file doesn't need, and `passphrase` the new one.
export function importSealKey(filePassword: string, passphrase: string): Promise<KeyOutcome> {
  return invoke("import_seal_key", { filePassword, passphrase });
}

// Shows the system's dialog. The file has the passphrase of the seal key.
export function exportSealKey(): Promise<KeyOutcome> {
  return invoke("export_seal_key");
}

// Doesn't ask first.
export function deleteSealKey(): Promise<KeyOutcome> {
  return invoke("delete_seal_key");
}

// Without `force`, unsaved work stays. After "closeAsked", the app also ends if this
// answers "closed". It forgets that the user wanted that as soon as it accepts values,
// opens a document, or answers "unsaved" or "saving" to a call without `force`.
export function closeDocument(force: boolean): Promise<CloseOutcome> {
  return invoke("close_document", { force });
}

// Called once, when the page can show notices. What the app had to say before is
// sent then.
export function watch(onNotice: (notice: Notice) => void): Promise<void> {
  return invoke("watch", { channel: new Channel<Notice>(onNotice) });
}

// The error of a command as one of its kinds, which the app has logged. Undefined for
// anything else, which is a bug. Only the name of the command is logged then, because
// the error itself could quote something of the document.
export function knownError<E extends { kind: string }>(
  error: unknown,
  command: string,
): E | undefined {
  if (typeof error === "object" && error !== null && "kind" in error) return error as E;
  void report(`${command} failed without a known error`);
  return undefined;
}

// Writes to the app's log what kind of error there was, and where in the code. Never its
// text, which could quote something of a document. `where` is a name from the code, for an
// error that doesn't say its place.
export function reportError(error: unknown, where: string): Promise<void> {
  return send(() => {
    if (!(error instanceof Error)) return `unknown at ${where}`;
    return `${error.constructor.name} at ${placeOf(error) ?? where}`;
  });
}

// Only for a text from the code or a name that the web view has, never for what an error says.
export function report(text: string): Promise<void> {
  return send(() => text);
}

// Never fails: an error in here would be reported too, and so on without end.
async function send(text: () => string): Promise<void> {
  try {
    await pageError(text());
  } catch {
    // There is nowhere else to report it.
  }
}

// The first place in the app's bundle, as a file name without its folder.
function placeOf({ name, message, stack = "" }: Error): string | undefined {
  let frames = stack;
  // On Windows, the stack begins with the name and the message, which could look like a
  // place. If one of them was changed since, nobody knows where the frames begin. One
  // case can't be told apart: a message that was cut right before a line that looks like
  // a frame itself. No code of the page changes a message.
  if (stack.startsWith(`${name}:`) || /^ {4}at /m.test(stack)) {
    const head = message ? `${name}: ${message}\n` : `${name}\n`;
    if (!stack.startsWith(`${head}    at `)) return undefined;
    frames = stack.slice(head.length);
  }
  return frames.match(/\/assets\/([\w-]+\.js:\d+:\d+)/)?.[1];
}

// ------------------------------------------------------------------ the server

// All of these throw a ServerError.

export const connection = () => invoke<ConnectionState>("connection");
// Ends when the person has logged in in the browser, or with an error.
export const connectServer = (server: string, key: string) =>
  invoke<ConnectionState>("connect", { server, key });
export const chooseAccount = (id: string) => invoke<ConnectionState>("choose_account", { id });
export const cancelConnect = () => invoke<void>("cancel_connect");
export const disconnect = (forgetSent: boolean) =>
  invoke<ConnectionState>("disconnect", { forgetSent });
export const openConsole = () => invoke<void>("open_console");

export const sendEntries = (document: number) => invoke<SendView>("send_entries", { document });
export const setSendEntries = (document: number, revision: number, entries: SendEntries) =>
  invoke<void>("set_send_entries", { document, revision, entries });
export const discardSendEntries = (document: number) =>
  invoke<void>("discard_send_entries", { document });
// Throws if nothing was sent for sure, or `cancelled`.
export const sendDocument = (document: number, revision: number, anyway: boolean) =>
  invoke<SendOutcome>("send_document", { document, revision, anyway });
export const cancelSend = () => invoke<void>("cancel_send");
export const checkSend = (id: string) => invoke<SendOutcome>("check_send", { id });
// Only what the server doesn’t have any more. Throws `stillThere` if it does.
export const forgetSend = (id: string) => invoke<void>("forget_send", { id });
export const sendDraft = (id: string) => invoke<SendOutcome>("send_draft", { id });

export const sentPage = (start: number) => invoke<SentPage>("sent", { start });
export const newSentList = () => invoke<void>("new_sent_list");
export const envelope = (id: string) => invoke<EnvelopeView>("envelope", { id });
// False if the person cancelled it.
export const download = (id: string) => invoke<boolean>("download", { id });
export const cancelDownload = () => invoke<void>("cancel_download");
