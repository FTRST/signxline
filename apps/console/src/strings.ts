const numbers = new Intl.NumberFormat();

export const labels = { setSubject: "Subject", setMessage: "Message", addFile: "Added file",
  orderFiles: "Order of the files", replaceFile: "Replaced file", removeFile: "Removed file",
  person: "Person", removePerson: "Removed person" };

export const en = {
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
  count: (page: number, total: number) => total === 1
    ? `Page ${numbers.format(page)} of results for 1 envelope.`
    : `Page ${numbers.format(page)} of results for ${numbers.format(total)} envelopes.`,
};
