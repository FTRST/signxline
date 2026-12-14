// The app's commands, one function for each. Only this file imports
// @tauri-apps/api. The Rust side is src-tauri/src/commands.rs.
import { invoke } from "@tauri-apps/api/core";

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

export function pageReady(): Promise<void> {
  return invoke("page_ready");
}

export function pageError(text: string): Promise<void> {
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

// Writes an error to the app's log. Never fails: an error in here would be
// reported too, and so on without end.
export async function logError(error: unknown): Promise<void> {
  try {
    await pageError(describe(error));
  } catch {
    // There is nowhere else to report it.
  }
}

// The name, the message and the first place in the code, as a file name without
// its folder. Of other values only text is used, because an object could hold
// anything.
function describe(error: unknown): string {
  if (error instanceof Error) {
    const place = error.stack?.match(/[^/\\()\s@]+:\d+:\d+/)?.[0];
    const text = withoutPlaces(`${error.name}: ${error.message}`);
    return `${text}${place ? ` (${place})` : ""}`;
  }
  return typeof error === "string" ? withoutPlaces(error) : `not an error but: ${typeof error}`;
}

// Replaces the first address or path and everything after it. A path can have
// spaces in it, so nobody can say where it ends.
//
// Plan 4.2, which opens documents, must look at this again: a file name without
// a folder, or text of a document, is not recognised.
function withoutPlaces(text: string): string {
  const place = "[address or path]";
  return (
    text
      // More isn't logged anyway, and the patterns are slow on a very long text.
      .slice(0, 1000)
      // Half a character at the cut, which the Rust side would refuse.
      .replace(/[\uD800-\uDBFF]$/, "")
      // scheme://…, data:…, blob:…, C:\…, C:/… and \\server\…
      .replace(/(?:\b[a-z][a-z\d+.-]*:\/\/|\b(?:data|blob):\S|\b[a-z]:[\\/]|\\\\)[^]*/i, place)
      // /…, but not the one in "and/or". No lookbehind, which older versions of
      // macOS don't know.
      .replace(/(^|[^\w/])\/\S[^]*/, `$1${place}`)
  );
}
