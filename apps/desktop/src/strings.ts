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
} as const;
