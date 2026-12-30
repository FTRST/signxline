const updating =
  "An update is being installed, so nothing can be changed, opened or saved now. The app will restart when it is done.";

// Every text the page shows is here, so that it can be translated later.
export const strings = {
  productName: "signxline",
  version: (version: string) => `Version ${version}`,
  // Must be true in a build without updates too.
  privacy: "Nothing leaves this computer, except when the app checks for updates.",
  autoCheck: "Check for updates automatically",
  loadFailed: "The settings could not be loaded. Please start the app again.",
  saveFailed: "The setting could not be saved.",

  updates: {
    heading: "Updates",
    off: "This build doesn't update itself.",
    newest: "You have the newest version.",
    checking: "Checking for updates.",
    available: (version: string) => `Version ${version} is available.`,
    downloading: "Downloading the update.",
    installing: "Installing the update. The app will restart.",
    unfinished:
      "The last update did not finish. Check again, or get the new version from the download page.",
    progress: "Download progress",
    notes: "What is new",
    check: "Check for updates",
    checkAgain: "Check again",
    install: "Install and restart",
    openPage: "Open download page",
    openPageFailed: "The download page could not be opened.",
  },

  // One for each kind of UpdateError. The page isn't told whether a check or an
  // installation failed, so a text must be true for both if both can cause it.
  updateErrors: {
    offline:
      "The update server could not be reached. Make sure that this computer is online, then check again.",
    badSignature:
      "The signature of the update is not valid, so it was not installed. Check again later.",
    tooLarge:
      "The update is larger than expected, so it was not installed. Check again later, or get the new version from the download page.",
    insecure:
      "The connection to the update server was not secure, so it was stopped. Check again later, or from another network.",
    busy: "Another check or update is still running. Wait until it is done, then check again.",
    installFailed:
      "The update could not be installed. Check again, or get the new version from the download page.",
    // The path is last, so that no full stop looks like a part of it.
    appMoved: (path: string) =>
      `The update could not be installed, and the app could not be put back in its place. Move it back, or get the new version from the download page. The app is now here: ${path}`,
    other: "The check or the update did not work. Check again, or go to the download page.",
  },

  licences: {
    button: "Licences",
    none: "This build comes without the licence texts.",
    failed: "The licence texts could not be loaded.",
  },

  openPdf: "Open PDF…",
  updating,
  unsaved: "There is unsaved work. This document has to be saved or closed first.",
  loadedAgain:
    "This page was loaded again. Your last entries may be missing, so please check them before you save.",
  refused:
    "The app could not take your last changes, and makes no copy without them. Saving tries it once more. If that doesn't help, change or clear what you entered last, for example a text that is too long.",
  documentFailed: "The open document could not be shown. Please open a file again.",
  openFailed: "The file could not be opened. Please try again.",
  closeFailed: "The document could not be closed. Please try again.",

  // One for each kind of DocumentError.
  documentErrors: {
    password: "This file is protected with a password, so it can't be opened here.",
    signed: "This file is already signed. A new signature would make that one invalid.",
    damaged: "This file is damaged, or it is not a PDF.",
    tooLarge: "This file is too large.",
    tooComplex: "This file is too complex to be opened here.",
    layers: "This file has layers that can be switched on and off, which can't be opened here.",
    cannotDraw: "This file has a field or a note that can't be shown here.",
    unreadable:
      "The file could not be read. Make sure that it is still there and that you may open it.",
    crashed: "The file could not be read to its end. It may be damaged.",
    noDocument: "No document is open any more.",
    refused: "The app refused to open this file.",
    updating,
  },

  saved: "The signed copy is saved.",
  savedNotAll:
    "The signed copy is saved, but it doesn't have your last changes. Save again to have them in a copy.",
  unusable:
    "Nothing was saved, because what is marked can't be drawn. Change or clear it: it may be too long for its place, or have characters that the app doesn't know.",
  changedMeanwhile:
    "Nothing was saved, because something could not be drawn. You have changed it since, so please save again.",
  noImage: {
    signature: "Nothing was saved, because there is no signature yet.",
    initials: "Nothing was saved, because there are no initials yet.",
  },
  // One for each kind of SaveError that has no text above.
  saveErrors: {
    noDocument: "Nothing was saved, because the document is not open any more.",
    saving: "A copy is still being saved. Wait until that is done.",
    tooLarge: "Nothing was saved, because the copy would be too large.",
    tooComplex: "Nothing was saved, because the copy would be too complex.",
    crashed: "Nothing was saved, because the copy could not be made. Please try again.",
    isOriginal: "Nothing was saved. The original is never replaced, so choose another name.",
    unwritable:
      "The copy could not be written there. Choose another folder, or make sure that there is enough space.",
    other: "Nothing was saved, because something went wrong. Please try again.",
  },

  toolbar: {
    label: "Document",
    save: "Save signed copy…",
    close: "Close",
    place: "Add to the page",
    unsaved: "There are unsaved changes.",
    saved: "There are no unsaved changes.",
  },

  // An empty required field, asked before saving.
  missing: {
    question: "A field that must be filled in is still empty. Save the copy anyway?",
    save: "Save anyway",
    back: "Go back",
  },

  pages: "Pages",
  page: (page: number, count: number) => `Page ${page} of ${count}`,
  pageTooLarge: "This page is too large to be shown. It is still part of the copy.",
  pageFailed: "This page could not be shown.",
  tryAgain: "Try again",

  requiredMark: "*",
  requiredNote: "Fields with * must be filled in.",
  required: "Must be filled in.",
  unusableMark: "!",
  unusableHint: "This can't be drawn. Change or clear it.",
  unnamedField: (number: number) => `Field ${number}`,
  radio: (field: string, option: string) => `${field}: ${option}`,
  noChoice: "Nothing chosen",
  firstValueOnly:
    "Only one value can be chosen here. If the file had several, the first one is kept.",
  // The same for the whole document, because the text above is only there with the focus.
  firstValueNote:
    "In some lists of this file, several values can be chosen. Here it is only one, and if the file had several, the first one is kept.",
  signHere: "Signature",
  signField: (field: string) => `Signature: ${field}`,
  checked: "✓",

  // Items that the user places.
  items: {
    text: "Text",
    date: "Date",
    check: "Check mark",
    signature: "Signature",
    initials: "Initials",
  },
  itemOn: (item: string, page: number) => `${item} on page ${page}`,
  itemKeys:
    "Arrow keys move it, and faster with Shift. Shift, Alt and arrow keys change its size. Delete removes it.",
  removeItem: (item: string) => `Remove: ${item}`,
  removeMark: "×",
} as const;
