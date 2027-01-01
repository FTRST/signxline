const updating =
  "An update is being installed, so nothing can be changed, opened or saved now. The app will restart when it is done.";

// For the commands for the seal key.
const newPassphrase = {
  tooShort: "The passphrase must have at least 10 characters.",
  badPassphrase:
    "The passphrase has a character that a key file can't take, such as an emoji. Please choose another passphrase.",
};
const onlyEcdsa = "Only ECDSA keys on the curves P-256 and P-384 work.";
const makeFailed = "No seal key was made, because something went wrong. Please try again.";
const importFailed = "No seal key was imported, because something went wrong. Please try again.";
const exportFailed =
  "The seal key was not exported, because something went wrong. Please try again.";
const deleteFailed = "The seal key could not be deleted. Please try again.";

// Every text the page shows is here, so that it can be translated later.
export const strings = {
  productName: "signxline",
  version: (version: string) => `Version ${version}`,
  // Must be true in a build without updates too.
  privacy:
    "You can work offline. The app connects to a signing server only if you set one up. Updates can also use the network.",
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
  // After the user wanted to end the app, which can have forgotten it.
  closedForEnd:
    "The document is closed. If the app is still open, please close its window once more.",

  // Asked before unsaved work is given up, one for each thing that the user can want.
  questions: {
    end: {
      title: "Close the app without saving?",
      text: "There is unsaved work in this document. It is lost if the app is closed now.",
      yes: "Close without saving",
      no: "Go on working",
    },
    close: {
      title: "Close the document without saving?",
      text: "There is unsaved work in this document. It is lost if the document is closed now.",
      yes: "Close without saving",
      no: "Keep the document",
    },
    open: {
      title: "Open another file without saving?",
      text: "There is unsaved work in this document. The document is closed first, and the work is lost, also if you choose no other file then.",
      yes: "Give up the work",
      no: "Keep the document",
    },
    file: {
      title: "Open the new file without saving?",
      text: "Another file is waiting to be opened. It takes the place of this document, and the unsaved work in it is lost.",
      yes: "Give up the work",
      no: "Keep the document",
    },
  },
  // For the end of the app, if the page has no document to show.
  endNotShown:
    "The open document can't be shown here, and it may have unsaved work. That is lost if the app is closed now.",
  // In a dialog, while a file or the end of the app waits.
  waiting:
    "A file is waiting to be opened, or the app to be closed. Please finish or close this first.",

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
    "Nothing was saved, because what is marked can't be drawn. Change or clear it: it may be too long for its place, have characters that the app doesn't know, or stand for more than one option of its list.",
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
    isOriginal:
      "Nothing was saved. The original is never replaced, and neither is a file that is just being opened, so choose another name.",
    isKeyFile:
      "Nothing was saved. The app keeps the seal key in that file, so choose another name.",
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
  unusableChoiceHint:
    "This can't be drawn, or it can mean more than one option of the list. Change or clear it.",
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

  dialog: {
    close: "Close",
    cancel: "Cancel",
    wait: "Please wait.",
  },

  // The buttons that open this dialog.
  editor: {
    label: "Your signature and initials",
    signature: "Signature…",
    initials: "Initials…",
  },

  // The dialog for the image of the signature, or for that of the initials.
  signature: {
    title: { signature: "Your signature", initials: "Your initials" },
    current: {
      signature: "The signature that is used now",
      initials: "The initials that are used now",
    },
    fromBefore: {
      signature:
        "This page was loaded again. The signature that you made before is still used, but it can't be shown here. You can make a new one.",
      initials:
        "This page was loaded again. The initials that you made before are still used, but they can't be shown here. You can make new ones.",
    },
    methods: "Type it or draw it",
    typed: "Type",
    drawn: "Draw",
    name: { signature: "Your name", initials: "Your initials" },
    font: "Font",
    fonts: {
      Pacifico: "Pacifico",
      Sacramento: "Sacramento",
      Yellowtail: "Yellowtail",
      "sans-serif": "Plain",
      serif: "Plain, with serifs",
    },
    pad: "Area to draw in",
    padHint: "Draw with a mouse, a pen or a finger. With a keyboard, type instead.",
    clear: "Clear",
    preview: "Preview",
    use: "Use this",
    shorter: "This would be too small to read. Enter something shorter, or draw it.",
    missing: "One of the characters can't be shown in this font. Choose another font, or draw it.",
    visible: "Enter something that can be seen, or draw it.",
    failed: "This could not be made into an image. Please try again.",
    refused: {
      signature:
        "The app could not take this image. There is no signature now, not even one that you made before. Please make a new one.",
      initials:
        "The app could not take this image. There are no initials now, not even some that you made before. Please make new ones.",
    },
    unheard: "The app may not have this image. Please try again.",
  },

  // The dialog before a copy is saved, if there is a seal key.
  saveDialog: {
    title: "Save signed copy",
    seal: "Seal the copy",
    sealNote: "The seal shows that the copy hasn't been changed since.",
    key: (subject: string) => `It is sealed with the key of: ${subject}`,
    keyUnusable:
      "The app can't read the certificate beside the seal key, so it can't say whose key it is. If you type the passphrase, the app reads the certificate from the key and then asks you again.",
    passphrase: "Passphrase of the seal key",
    passphraseMissing: "Enter the passphrase of the seal key, or save the copy without a seal.",
    clock: "The time in the seal is that of this computer's clock.",
    save: "Save…",
    saving: "The copy is being made and saved.",
  },

  // One for each kind of KeyError that a copy can fail with, when it was to be sealed.
  // `badSeal` is a kind of SaveError.
  sealErrors: {
    wrongPassphrase:
      "Nothing was saved, because the passphrase is not that of the seal key. Please type it again.",
    io: "Nothing was saved, because the files of the seal key could not be read or written. The passphrase is not the reason. Make sure that there is enough space, then try again.",
    // Also said before anything was to be saved, if the key goes while the dialog is open. It
    // can stay on the page after the dialog, so it must be true with another key too.
    noKey:
      "The copy isn't saved yet. The seal key is gone, but the copy can still be saved without a seal.",
    expired:
      "Nothing was saved. By this computer's clock, the certificate of the seal key has expired. If the clock is right, you need another key for a seal.",
    notYetValid:
      "Nothing was saved. By this computer's clock, the certificate of the seal key is not valid yet. Make sure that the clock is right.",
    rsaNotSupported: `Nothing was saved, because the app can't seal with this key. ${onlyEcdsa}`,
    unusable: "Nothing was saved, because the app can't seal with this key.",
    // Also said if only the file was wrong, and the app may still be unable to read it. So
    // this says neither that something wrong was shown nor that it is right now.
    otherCertificate:
      "Nothing was saved yet, because the app may not have shown whose key this is. Read what it says about the key now, then type the passphrase again.",
    badSeal:
      "Nothing was saved, because the sealed copy failed its check. Please try again, or save the copy without a seal.",
    other: "Nothing was saved, because the copy could not be sealed. Please try again.",
  },

  sealKey: {
    heading: "Seal key",
    none: "With a seal key of your own, the app can seal a copy, which shows whether the copy was changed later.",
    subject: (subject: string) => `This key seals as: ${subject}`,
    issuer: (issuer: string) => `Its certificate was issued by: ${issuer}`,
    selfSigned: "Nobody else vouches for the name.",
    notAfter: (date: string) => `It can be used until: ${date}`,
    unusable:
      "There is a seal key, but the app can't read the certificate beside it. The key itself may still work. When you seal a copy with it, the app writes the certificate again, and asks you before it seals.",
    make: "Make a seal key…",
    import: "Import a seal key…",
    export: "Export…",
    delete: "Delete…",

    replace: {
      title: "Replace the seal key?",
      text: "There is a seal key already. A new one replaces it for good. If you still need it, export it first.",
      yes: "Go on",
      no: "Keep the key",
    },
    askDelete: {
      title: "Delete the seal key?",
      text: "It is deleted for good. If you still need it, export it first. Copies that have a seal already keep it.",
      yes: "Delete the key",
      no: "Keep the key",
    },

    makeTitle: "Make a seal key",
    makeWarning:
      "Viewers will show a seal with this key as made by an unknown signer. Such a seal shows that the copy is unchanged, not who made it.",
    name: "Name",
    email: "Email address (optional)",
    importTitle: "Import a seal key",
    importNote: `The file must be a PKCS#12 file (.p12 or .pfx), or a PEM file with the key and its certificate. ${onlyEcdsa}`,
    filePassword: "Password of the file (a PEM file needs none)",
    passphrase: "New passphrase, at least 10 characters",
    again: "The same passphrase again",
    passphraseNote:
      "The app asks for this passphrase each time it seals a copy. Nobody can recover it: without it, the key can't be used any more.",
    different: "The two passphrases are not the same. Please type them again.",
    makeButton: "Make the key",
    importButton: "Choose the file…",
    working: "Please wait. This can take a moment.",

    made: "The seal key is made.",
    imported: "The seal key is imported.",
    exported: "The seal key is exported. The file has the same passphrase as the key.",
    deleted: "The seal key is deleted.",

    // For each command, one for each kind of KeyError. The last ones are kinds that the
    // command doesn't cause.
    errors: {
      make: {
        ...newPassphrase,
        badName: "Enter a name with at most 64 characters, all in one line.",
        badEmail:
          "This email address can't be put into a certificate. Correct it, or leave it empty.",
        io: "The seal key could not be saved. Make sure that there is enough space, then try again.",
        unusable: makeFailed,
        noKey: makeFailed,
        wrongPassphrase: makeFailed,
        expired: makeFailed,
        notYetValid: makeFailed,
        rsaNotSupported: makeFailed,
        otherCertificate: makeFailed,
        isOwnFile: makeFailed,
        isOriginal: makeFailed,
      },
      import: {
        ...newPassphrase,
        wrongPassphrase:
          "The password of the file is wrong, or the file is damaged. Type the password again, then choose the file again.",
        expired: "By this computer's clock, the certificate in this file has expired.",
        notYetValid:
          "By this computer's clock, the certificate in this file is not valid yet. Make sure that the clock is right.",
        rsaNotSupported: `The app can't seal with the key in this file. ${onlyEcdsa}`,
        unusable:
          "The app can't seal with what is in this file. It must have exactly one key, together with the certificate of that key.",
        io: "The file could not be read, or the key could not be saved. Make sure that the file is still there and that there is enough space, then try again.",
        noKey: importFailed,
        badName: importFailed,
        badEmail: importFailed,
        otherCertificate: importFailed,
        isOwnFile: importFailed,
        isOriginal: importFailed,
      },
      export: {
        noKey: "Nothing was exported, because there is no seal key any more.",
        isOwnFile:
          "Nothing was exported, because the app itself keeps the key in this file. Choose another name or another folder.",
        isOriginal:
          "Nothing was exported, because this PDF is open in the app, or was just being opened. Choose another name or another folder.",
        io: "The seal key could not be exported. Choose another folder, or make sure that there is enough space.",
        unusable: exportFailed,
        wrongPassphrase: exportFailed,
        tooShort: exportFailed,
        badPassphrase: exportFailed,
        badName: exportFailed,
        badEmail: exportFailed,
        expired: exportFailed,
        notYetValid: exportFailed,
        rsaNotSupported: exportFailed,
        otherCertificate: exportFailed,
      },
      delete: {
        noKey: "There is no seal key any more.",
        io: "Not all files of the seal key could be deleted. Please try again.",
        unusable: deleteFailed,
        otherCertificate: deleteFailed,
        isOwnFile: deleteFailed,
        isOriginal: deleteFailed,
        wrongPassphrase: deleteFailed,
        tooShort: deleteFailed,
        badPassphrase: deleteFailed,
        badName: deleteFailed,
        badEmail: deleteFailed,
        expired: deleteFailed,
        notYetValid: deleteFailed,
        rsaNotSupported: deleteFailed,
      },
    },
    // An error without a kind: nobody knows what was done.
    failed: "Something went wrong. Look at what is said here about the seal key, then try again.",
  },
} as const;

export const server = {
  left: "Points from the left",
  top: "Points from the top",
  prepareFailed: "The app couldn’t take your last changes. Check your entries and try again.",
  dot: "·",
  space: " ",
  recorded: "On this list since",
  title: "Server connection",
  connect: "Connect",
  login: "Log in again",
  address: "Server address",
  key: "Integration key",
  waiting: "Finish logging in in your browser.",
  choose: "Choose an account",
  temporary: "You’ll need to log in again when you restart the app.",
  disconnect: "Disconnect",
  forget: "Forget the list on this computer. Documents that may have been sent stay on the list.",
  browser: "Your browser may still be logged in after you disconnect.",
  remove: "The password store couldn’t remove these entries",
  redirect: "Redirect addresses for the integration key",
  copy: "Copy addresses",
  copied: "Addresses copied.",
  copyFailed: "Select the addresses and copy them by hand.",
  close: "Close",
  cancel: "Cancel",
  sent: "Sent documents",
  refresh: "Refresh",
  read: "Last read",
  previous: "Previous",
  next: "Next",
  check: "Check again",
  draft: "Send the draft",
  asWas: "Send this draft as it was then, without any later changes on this computer?",
  console: "Open the console",
  onlyHere:
    "This server is too old to say what was sent from elsewhere. The list has only what this app sent from this computer.",
  reason: "Reason:",
  missing: "No longer available",
  forgetOne: "Take off the list",
  forgotten: "It is no longer on the list.",
  empty: "There are no sent documents here yet.",
  download: "Download sealed copy",
  downloaded: "The copy was saved.",
  reset: "Start a new list",
  resetAsk: "Start a new list? The app won’t be able to check the old records.",
  changed: "Last changed",
  time: "Sent on",
  state: {
    unknown: "This document may have been sent. Check again in Sent documents.",
    draft: "The document is still a draft.",
    sent: "The document was sent.",
  },
  notRecorded: "The app couldn’t record this result in the list.",
  status: {
    created: "Draft",
    sent: "Sent",
    delivered: "Opened",
    completed: "Completed",
    declined: "Declined",
    voided: "Voided",
  },
  person: {
    created: "Waiting for their turn",
    sent: "Sent",
    delivered: "Opened",
    completed: "Signed",
    declined: "Declined",
    other: "Status unavailable",
  },
  start: "Send for signature…",
  send: "Send",
  again: "Send again",
  anyway: "Send anyway",
  sending: "Preparing and sending the document. You can cancel only while the draft is being made.",
  unsaved: "There are unsaved entries for sending.",
  discard: "Discard entries",
  discardAsk: "Discard the signers, fields and message?",
  required: "A field that must be filled in is still empty. Send anyway?",
  copyNote:
    "The server gets a copy with your entries and signature, without a seal. It seals the completed document. The original stays as it is.",
  signers: "Signers",
  name: "Name",
  email: "Email address",
  add: "Add signer",
  removeSigner: "Remove signer",
  order: "One after the other",
  together: "All at once",
  fields: "Fields",
  page: "Page",
  kind: "Field",
  signer: "Signer",
  place: "Add field",
  keys: "Drag a field or use the arrow keys. Hold Shift for ten points. Delete removes it.",
  small: "This field won’t fit on this page.",
  kinds: {
    signature: "Signature",
    initials: "Initials",
    dateSigned: "Date of signing",
    fullName: "Full name",
  },
  subject: "Subject",
  message: "Message",
  summary: "Check before sending",
  needed: "Give each signer a name, an email address and at least one signature field.",
  position: (x: number, y: number) => `${x} points from the left, ${y} from the top`,
  errors: {
    address: "Check the server address.",
    file: "The app couldn’t read or write a file.",
    secondInstance: "The app is open a second time. This window can’t use the server.",
    ports: "All three login addresses are in use.",
    browser: "The browser couldn’t be opened.",
    cancelled: "Cancelled.",
    timeout: "Time ran out. Please try again.",
    denied: "Login was denied.",
    noAccount: "There is no account for this login.",
    offline: "The server couldn’t be reached.",
    untrusted: "The connection isn’t secure.",
    loggedOut: "Please log in again.",
    notAllowed: "This account doesn’t have permission.",
    tooLarge: "The document is too large.",
    unexpected: "The app didn’t get the answer it expected.",
    updating,
    noDocument: "The document is no longer open.",
    stale: "The entries have changed. Reopen the page.",
    stillThere: "The server still has this document, so it stays on the list. Refresh the list.",
    alreadySent: "These entries were used before. Send another copy?",
    unsettled: "An earlier document may have been sent. Send another one anyway?",
    sentListUnreadable: "The list of sent documents can’t be read.",
    sentListFull: "The list is full. Check the outstanding drafts first.",
    noSealedFile: "There is no sealed file.",
    isOriginal: "Choose a different file from the open document.",
    isKeyFile: "Choose a different file from the seal key.",
    unwritable: "Choose another folder or file name.",
    crashed: "The app couldn’t finish preparing the document.",
    tooComplex: "The document is too complex.",
    busy: "The server is busy. Please try again later.",
    refused: "The server refused the request.",
    unusable: strings.unusable,
  },
  retry: (seconds: number) => `Try again in ${seconds} seconds.`,
};
