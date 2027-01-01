// What the commands for the server take, give and throw. The Rust side is
// src-tauri/src/server/. Times are RFC 3339 texts.

// What every command here throws.
export type ServerError =
  | {
      kind:
        | "address"
        | "file"
        | "secondInstance"
        | "ports"
        | "browser"
        | "cancelled"
        | "timeout"
        | "denied"
        | "noAccount"
        | "offline"
        | "untrusted"
        | "loggedOut"
        | "notAllowed"
        | "tooLarge"
        | "unexpected"
        // An update is being installed.
        | "updating"
        // The document or the entries aren't those that the app has.
        | "noDocument"
        | "stale"
        // These entries were sent already. To send them again, set them again.
        | "alreadySent"
        | "stillThere"
        // An earlier send may have worked. `anyway` sends all the same.
        | "unsettled"
        // sent.json can't be read. `newSentList` begins a new one.
        | "sentListUnreadable"
        // 1,000 records, and the outcome of none of them is known.
        | "sentListFull"
        | "noSealedFile"
        // The target of a download.
        | "isOriginal"
        | "isKeyFile"
        | "unwritable"
        | "crashed"
        | "tooComplex";
    }
  | { kind: "busy"; seconds: number | null }
  | { kind: "refused"; code: string }
  // As for a copy: this value can't be drawn or doesn't fit.
  | { kind: "unusable"; place: { group: string } | { placed: number } };

export interface Connection {
  server: string;
  key: string;
  accountId: string;
  accountName: string;
  name: string;
  email: string;
}

export interface ConnectionState {
  // Null if nobody is connected.
  current: Connection | null;
  // False if the login has ended. `current` stays, to log in again.
  loggedIn: boolean;
  // Whether the login outlives the app.
  kept: boolean;
  // The accounts to choose from, after a login with several.
  choices: { id: string; name: string }[];
  waiting: boolean;
  // Entries of the password store that couldn't be removed, by their user name there.
  removalFailed: string[];
  // To register with the server, for the key.
  redirectAddresses: string[];
}

export type SignerFieldKind = "signature" | "initials" | "dateSigned" | "fullName";

export interface SignerField {
  // Starts at 1.
  page: number;
  // The top left corner in whole points. The size is `fieldSizes` of the kind.
  x: number;
  y: number;
  kind: SignerFieldKind;
}

// The server's sizes, in points.
export const fieldSizes: Record<SignerFieldKind, { width: number; height: number }> = {
  signature: { width: 140, height: 40 },
  initials: { width: 56, height: 40 },
  dateSigned: { width: 120, height: 17 },
  fullName: { width: 120, height: 17 },
};

export interface Signer {
  name: string;
  email: string;
  fields: SignerField[];
}

// The entries may be incomplete; `sendDocument` refuses those that are.
export interface SendEntries {
  signers: Signer[];
  // One after the other, or all at once.
  inOrder: boolean;
  subject: string;
  message: string;
}

export interface SendView {
  // Set by the page, higher with each change. The next one must be higher than this,
  // also after the entries were discarded.
  revision: number;
  entries: SendEntries | null;
  unsaved: boolean;
  // Whether these entries were sent.
  sent: boolean;
}

// "draft" was refused by the server, so it wasn't sent. "unknown" may have been.
export type SendState = "sent" | "draft" | "unknown";

export interface SendOutcome {
  id: string;
  state: SendState;
  // Why it isn't sent, or isn't known to be.
  error: ServerError | null;
  // The outcome couldn't be written to the list.
  notRecorded: boolean;
}

export type EnvelopeStatus =
  | "created"
  | "sent"
  | "delivered"
  | "completed"
  | "declined"
  | "voided";

export interface SentItem {
  id: string;
  state: SendState;
  // When the app put it on its list. Null if it is from the server's.
  at: string | null;
  // Null if a good answer of the server didn't have it.
  envelope: {
    subject: string;
    status: EnvelopeStatus;
    sent: string | null;
    changed: string | null;
  } | null;
}

export interface SentPage {
  // Unknown ones and drafts, on every page and not counted in `total`.
  unsettled: SentItem[];
  items: SentItem[];
  start: number;
  total: number;
  // False if the server is too old to say what was sent elsewhere.
  everywhere: boolean;
  // When the server was asked.
  read: string;
}

export interface EnvelopeView {
  id: string;
  state: SendState;
  subject: string;
  status: EnvelopeStatus;
  sent: string | null;
  changed: string | null;
  signers: {
    // Who was entered elsewhere can have neither.
    name: string | null;
    email: string | null;
    // "created" waits for its turn.
    status: "created" | "sent" | "delivered" | "completed" | "declined" | "other";
    order: number;
    // Why they declined.
    reason: string | null;
  }[];
  // Completed, and the server has the sealed files.
  canDownload: boolean;
  read: string;
}
