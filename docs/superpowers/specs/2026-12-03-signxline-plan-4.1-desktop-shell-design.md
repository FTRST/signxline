# signxline — Plan 4.1 Design: Desktop Shell and Packaging

- **Status:** Reviewed, awaiting the maintainer's answers (§9)
- **Date:** 2026-12-03
- **Covers:** Plan 4.1 ([#23](https://github.com/occupysaas/signxline/issues/23)),
  and the choices of sub-project 4 that it can't do without (§2)
- **Parents:** [roadmap](2026-11-06-signxline-roadmap-design.md) (§3.5, §4.1,
  §5.4, §7.4, §9), [breakdown](2026-11-06-signxline-breakdown-estimates.md)
  (§5, §7), [brief](../../paths/plan-4.1-desktop-shell.md)

## 1. Purpose

An installable desktop app that does nothing yet except start, show what it
is and keep itself up to date. Plans 4.2 to 4.6 fill it in. This plan
settles what is costly to change after the first release: the app's
identity, the update key, the update address, and how builds are signed.

### 1.1 Done when

1. `apps/desktop` builds and starts on Linux, macOS and Windows. CI proves
   it on all three by starting the built app and waiting for its page to
   report ready (§8).
2. CI builds an installer for each platform.
3. On macOS and Windows, a test updates an installed older version to a
   newer one, and a tampered, an older and a wrongly signed update are
   refused. On Linux the app reports the newer version (§5.3).
4. A release workflow signs, notarises and drafts a release. It drafts
   nothing when a signing secret is missing (§7).
5. The checks of the server workspace neither build the app nor need its
   system packages.

**What can't be shown without the maintainer:** that a real certificate
signs and notarises. The steps are written and checked as far as possible,
and the first release with real certificates is their test. The pull request
must say so.

### 1.2 Out of scope

- Any PDF, template or server feature (4.2 to 4.6), and opening files from
  the system's file manager (4.2).
- App stores, Flatpak, Snap, RPM, ARM builds for Linux and Windows, mobile.
- Beta channels, staged roll-out, delta updates, telemetry, crash reports.
- Publishing. It waits for the trademark search (roadmap §9.1).

### 1.3 Handed to Plan 4.2

Its brief doesn't list these four:

- Opening files from the system's file manager. The packages of this plan
  register no file type, so 4.2 changes them too.
- A second start of the app: whether it goes to the first window (§4.4).
- A real answer of `may_close()`, so that an update doesn't close the app over
  unsaved work (§5.2).
- Keeping document content out of the errors that the page reports (§4.4).

## 2. Choices for sub-project 4

| Choice | Decision | Why |
|---|---|---|
| Shell | **Tauri 2** (2.13 today) | Confirms roadmap §9. The PDF engine is called directly from Rust. It uses the system's web view, so no browser is shipped |
| Front end | **Vue 3, TypeScript, Vite** | SP1 design §9.3 accepts Vue 3 for the signing UI, zeroauthy uses it, and Tiptap (4.3) publishes a Vue 3 package. If 1.5 picks something else, the two apps share styles and not components |
| Where code runs | Files, keys, network and PDFs in Rust. The page only displays, and asks through named commands | The page will show content from untrusted documents |
| Layout | `apps/desktop` is a **Cargo workspace of its own** | §3 |
| Network | The app makes no request except the update check (§5) until 4.6 | It is the offline app |

Electron was considered. It ships its own browser, so the app would look the
same everywhere, but be much larger and need a bridge to the Rust engine. It
doesn't settle the Linux licence question either (§9, question 1).

## 3. Structure

```
apps/desktop/
  package.json, package-lock.json, vite.config.ts, tsconfig.json, index.html
  src/                    the page: App.vue, the update notice, strings
  src-tauri/
    Cargo.toml            its own [workspace]
    Cargo.lock
    deny.toml             the root policy, limited to the shipped platforms
    tauri.conf.json       everything that is the same in every build
    tauri.package.conf.json  added for every package: the licence texts
    tauri.release.conf.json  for releases only: update address, public key,
                          Windows signing command (§5.4, §7.1)
    capabilities/main.json
    icons/
    src/                  main.rs, lib.rs, commands.rs, update.rs, settings.rs
  release/                manifest and signing scripts, with their tests
```

**Why its own workspace.** The brief expects a new member of the root
workspace. Then `cargo test --workspace` and `cargo clippy --workspace`, which
CI and every server contributor run, would compile Tauri and need WebKitGTK's
development packages on Linux. A trial resolve of the Rust packages in §6 gave
a lock file of 499 packages. `spikes/` is kept out for a similar reason. The
price is a second lock file. The app uses `signxline-pdf` by path from 4.2 on.
The root `Cargo.toml` gets `apps/desktop` in `exclude`, nothing else. The
roadmap (§4.1) also says one workspace, so this is question 7 in §9.

The toolchain is the root's `rust-toolchain.toml`. Node is needed for this
folder only. `package.json` names the supported version.

## 4. The app

### 4.1 Identity

| | Value |
|---|---|
| Product name | signxline |
| Executable | `signxline-desktop`, because the server's is `signxline` |
| Identifier | `io.github.occupysaas.signxline` |
| Version | its own, from `src-tauri/Cargo.toml`, starting at 0.1.0 |

The identifier names the folders for settings and data, and the macOS
bundle. Changing it later cuts users off from their data. The proposed one
is under a name the project controls without buying a domain. See §9.

The icon is original: a plain mark drawn for this plan. Its SVG source is in
the repository and the sizes are generated from it. It is a placeholder the
maintainer may replace.

### 4.2 The window

One window with the product name, the version, the sentence that nothing
leaves this computer except the check for updates, a switch for automatic
checks, a "Check for updates" button, the update notice (§5.2), and a link to
the licence texts.

All strings are in one message file, English only, as in SP1 design §9.3. The
page meets WCAG 2.2 AA: it works with the keyboard alone, the notice is a
live region, and it follows the system's light or dark theme.

### 4.3 What the page may do

- The page's content is bundled. The content security policy is
  `default-src 'self'` plus what Tauri's own messaging needs. No remote
  script, style, font or image, no `eval`, no inline script.
- Navigation away from the bundled page and new windows are refused in Rust.
- The capability file grants the app's own commands to the one window, and
  no plugin permission. In particular the updater's commands aren't granted,
  so a compromised page can't choose what is installed.
- Commands are listed one by one in `build.rs`. Without that list, Tauri
  lets every page call every command of the app.

| Command | Result |
|---|---|
| `page_ready()` | Logs `page ready`; the start test waits for it |
| `page_error(text)` | Logs an error of the page or a breach of the content policy, shortened and limited in number; the start test fails on one |
| `app_info()` | Version, platform, and how updates work in this build |
| `get_settings()` / `set_auto_check(bool)` | The one setting |
| `check_for_update()` | None, or the version and notes of an update |
| `get_update_state()` | What the update notice shows. The page asks once a second, because receiving events would need a plugin permission |
| `install_update(version)` | Installs the update that was found last, if it is `version`, the one the user agreed to. Any other is refused, so the page can't choose what is installed |
| `open_download_page()` | Opens the `desktop-stable` release page (§7.3) in the browser; takes no argument |
| `licences()` | The licence texts that come with the app (§6) |

Release notes are shown as plain text.

### 4.4 Settings and log

- Settings are one JSON file in the app's configuration folder, written to a
  temporary file and renamed. A missing file means defaults. An unreadable
  one is kept under another name, defaults are used, and the log says so.
- The file holds the switch, the time of the last automatic check, and the
  version an update was started for (§5.2).
- The app can be started twice. Both write the settings file whole, and the
  last one wins. That is harmless here. 4.2, which opens files, decides whether
  a second start should go to the first window.
- The log is a file in the app's log folder, limited to 1 MB plus one
  previous file. It has no names of the user's files and no document content,
  now or later. The text of `page_error` comes from the page, and the app can't
  tell what is in it. The page shows no document in this plan. Before 4.2 shows
  one, it must make sure that no such error can quote it.

## 5. Updates

### 5.1 Checking

- `tauri-plugin-updater`, called from Rust only.
- The address is fixed in the release build: `latest.json` in a GitHub
  release with the tag `desktop-stable` (§7.3). It isn't GitHub's "latest
  release" address, because that would be a server release as often as not.
- The app checks when 24 hours have passed since the last automatic check. It
  looks at that a few seconds after it starts and then every hour. A
  failed check counts, so a computer without a network isn't busy retrying.
  The user can check at any time. The switch turns the automatic check off.
- The request has no identifier, no account and no version in its address.
  GitHub sees the IP address, and the window says that a check is made.
- A failed automatic check is logged and not shown. A failed manual check is
  shown.

### 5.2 Installing

Nothing is downloaded or installed until the user presses "Install and
restart". Then:

1. Download, and check the signature and the signed version.
2. Ask one Rust function, `may_close()`. It always agrees in this plan. 4.2
   gives it a real answer, because the app closes next. It comes after the
   download, so that work done meanwhile counts.
3. Save the new version in the settings as *started*.
4. Install and restart.

**Failures.** Up to step 3, the installed version is untouched and the user
is told. If step 4 returns an error, *started* is cleared and the user is told.
What else can happen depends on the platform:

- On Windows the plugin starts the installer and ends the app at once, so the
  app can't see the installer fail. At the next start, if the running version
  is lower than *started*, the window says that the update didn't finish and
  offers the download page. *Started* is cleared at every start.
- On macOS the plugin puts the old app back if the exchange fails. If even
  that fails, it keeps the old app in another folder and names it, and the
  window shows that path.

### 5.3 Per platform

| Platform | Package | Update |
|---|---|---|
| macOS 12 or later, Intel and Apple Silicon in one app | `.dmg` | In place |
| Windows 10 and 11, x86-64 | NSIS installer for the current user, no administrator rights | In place |
| Linux x86-64, Ubuntu 22.04 and Debian 12 or later | `.deb`, built on Ubuntu 22.04 | The app reports the new version and opens the download page |

**Linux doesn't install its own updates,** although the brief says
"Auto-update" without an exception (§9, question 5). For a `.deb`, the updater
plugin runs `dpkg` as root. It tries `pkexec`, and if that fails it asks for the
user's password in a `zenity` or `kdialog` window and passes it to `sudo`. A
signing app shouldn't train people to type their password into such a window,
and the plugin has no switch for that step. An AppImage can update itself
without it, but contains copies of WebKitGTK and GTK (§9, question 1).

**No library in the `.deb`.** Tauri's bundler downloads a library that lets
GStreamer play audio and video from the app, and puts it into each `.deb`. There
is no setting for it. The app has neither, and the library would come without a
licence text, so a script of ours takes it out (`release/clean-deb.mjs`).

**macOS can ask for an administrator's password** when the app is in a folder
that the user can't change. That is the system's own dialog, and the app
doesn't see the password.

**WebView2.** Windows 11 includes it. On a computer without it, the installer
fetches it from Microsoft (Tauri's `downloadBootstrapper`). Including it would
add over 100 MB to every download. The release page says so.

### 5.4 What protects an update

- **The update key.** Every update file has a minisign signature, checked
  against the public key built into the app. The plugin can't skip this. The
  key is separate from the Apple and Windows certificates.
- **Old versions.** `latest.json` itself isn't signed. Someone who could
  change it could offer an old, validly signed version under a new number.
  `requireSignedVersion` is therefore on: the version is part of what is
  signed and must match. `allowDowngrades` stays off.
- **Transport.** HTTPS only, for `latest.json`, the update file and every
  redirect, which GitHub uses. The plugin checks only the first address of
  `latest.json`, so we set `https_only` on its HTTP client through
  `configure_client`. Its documentation asks for a pinned minor version then.
- **Size and time.** The plugin has no limits. Our progress callback notices
  when 300 MB are passed, and the download is then dropped. The check ends
  after 30 seconds and the download after 30 minutes. Both are set by us,
  because the plugin doesn't carry the first over to the second.
  `latest.json` is read without a size limit, and only the 30 seconds bound
  it. We accept that: whoever can change it controls the release page.
- **No key, no updates.** The public key and the address are in
  `tauri.release.conf.json`, which only the release workflow adds to the
  build. The file is committed with an empty key, and the maintainer fills it
  in. A build without it doesn't load the updater, and the window says "This
  build doesn't update itself." So a contributor's build never replaces
  itself with an official one.

**Losing the key** means that installed apps can never be updated again.
**Leaking it** lets its holder sign updates, though they must also change the
release. The maintainer creates it, keeps an offline copy, and no contributor
or agent ever sees it.

## 6. Dependencies

| Package | Licence | Use |
|---|---|---|
| `tauri` 2.13, `tauri-build` 2.8 | Apache-2.0 OR MIT | Shell |
| `tauri-plugin-updater` 2.14 | Apache-2.0 OR MIT | Updates |
| `tauri-plugin-opener` 2 | Apache-2.0 OR MIT | Opening the download page |
| `serde`, `serde_json`, `thiserror`, `time`, `tokio`, `tracing`, `tracing-subscriber`, `tempfile` (tests) | as in the root workspace | Settings, errors, timers, log |
| `semver` 1, `url` 2 | MIT OR Apache-2.0 | Versions, addresses. The updater already needs both |
| `vue` 3.5 | MIT | Page |
| `@tauri-apps/api`, `@tauri-apps/cli` 2.13 | Apache-2.0 OR MIT | Commands; build tool |
| `vite` 8, `@vitejs/plugin-vue` 6, `vue-tsc` 3, `vitest` 5, `happy-dom` 21 | MIT | Build and tests only |
| `typescript` | Apache-2.0 | Build only; the newest version `vue-tsc` works with |

- **Rust:** `cargo deny check` with `src-tauri/deny.toml`. A trial with the
  packages above, on 2026-12-03, had no advisory and one licence outside the
  list for the four shipped targets: `target-lexicon`, Apache-2.0 WITH
  LLVM-exception. It runs during the Linux build only and isn't in the app.
  See §9, question 2.
  Over all targets there was a second one, `webpki-root-certs`
  (CDLA-Permissive-2.0), which the shipped platforms don't use. That is why
  the file names the platforms.
- **npm:** a small script reads the licence of every package from
  `package-lock.json` and fails for one that isn't in the `CLEAN_ROOM.md`
  list, or that has none. It also fails for one that isn't from the npm
  registry or has no SHA-512 hash in that file. The first task of the plan runs
  it. `npm ci` installs exactly the lock file, with install scripts off.
  Vue's usual test helper, `@vue/test-utils`, isn't used: it brings in packages
  under BlueOak-1.0.0, which isn't in the list. The tests mount the page with
  Vue itself.
- **A choice of licences** ("MIT OR LGPL-2.1-or-later") passes both checks when
  one side is in the list, because we may then use the package under that side.
  "AND" needs both sides.
- **Notices:** MIT and BSD ask for their texts to go with the binary. The
  release build collects them with `cargo-about` (Apache-2.0 OR MIT, a tool)
  for Rust and a script for the npm packages that are in the page. The script
  adds the notices in subfolders and in comments with a copyright line. Some
  packages leave their text out, so it is in `release/licence-texts`. Rust's
  standard library is in the app too, and its notices come from the toolchain,
  as a file of their own. The app ships the result. A package without a text
  for its licence fails the build. A notice without a copyright line can still
  be overlooked.

## 7. Packaging and release

### 7.1 Signing

| | macOS | Windows |
|---|---|---|
| Needs | Apple Developer Program, a "Developer ID Application" certificate, an App Store Connect API key | A code-signing certificate; its key is on hardware or with a cloud service |
| Signs | Tauri's bundler, hardened runtime, no extra entitlements | Tauri's `signCommand`, calling `release/sign-windows.ps1`. It is in the release configuration only, so that other builds work without it |
| Then | Notarise and staple | Timestamp |
| Checked by | On the app: `codesign --verify --deep --strict`, `spctl --assess`, `stapler validate`. The `.dmg` is notarised and stapled in a step of our own, and checked with `spctl` and `stapler` | On the installer and the installed executable: `Get-AuthenticodeSignature` is `Valid`, and has a timestamp |

- The Windows script's signing call depends on the provider, so it can't be
  written before the maintainer picks one. Until then the script fails with
  that message. See §9, question 3.
- The `.deb` has no signature of the packaging system. It is signed with the
  update key (§7.2). `SHA256SUMS` only shows a damaged download.
- An unsigned app can be built for development. It never reaches a release.

### 7.2 Workflows

**`desktop.yml`**, for pull requests and pushes to `main` that touch
`apps/desktop`, `rust-toolchain.toml`, the `Makefile`, `deny.toml` or any workflow
(a test reads them all). From 4.2 on, it also runs for pushes to `main` that touch
`crates/signxline-core`, `-fonts`, `-pdf` or `-seal`, which the app is built with, but not
for pull requests, which would wait for a Mac. No secrets, and `contents: read`. It
runs the checks of §8 on the three platforms. It uploads nothing, because publishing
waits for the trademark search.

**`desktop-release.yml`**, for a tag `desktop-v<version>`. Each job has only
what it needs:

| Job | Does | Secrets | Repository |
|---|---|---|---|
| `check` | The tag equals the version in `Cargo.toml`, the commit is on `main`, the public key is filled in | none | read |
| `build`, one per platform | Builds, then signs, notarises and verifies (§7.1). Its first step stops if a secret is missing | That platform's certificate, from the environment `desktop-macos` or `desktop-windows`; none for Linux | read |
| `sign-updates` | Signs the update files for this version and checks each signature with the public key in the repository. Builds nothing | The update key, from the environment `desktop-update-key` | read |
| `draft` | Makes `latest.json` and `SHA256SUMS`, and the draft release | none | write |

- **The update key never meets a build.** With the key set during
  `tauri build`, every build script and macro of some 500 packages could read
  it. So Tauri doesn't make the update files. `sign-updates` runs
  `tauri signer sign --app-version <version>` on finished ones. Without
  `--app-version`, installed apps would refuse the update. The job installs
  only the locked Tauri command line, before the key is there.
- **The certificates** are given to the signing step only. The app is compiled
  in an earlier step: `tauri build --no-bundle`, then `tauri bundle`, both with
  the same target and configuration. This makes exposure smaller and isn't
  isolation. Code that ran in the first step can still change what the second
  one runs, on the same machine. A certificate can be revoked and replaced,
  the update key can't.
- **Checking signatures.** Tauri's command line signs but can't verify. A
  script with Node's own cryptography checks the signature of the file, the
  signature of its comment, and that the version in the comment is the tag's.
  Its tests use files signed by the real command line.
- **The macOS update file.** The bundler makes `app` and `dmg`, because with
  `dmg` alone it deletes the app. The script packs the stapled app with
  `signxline.app` as the only top-level entry and without macOS's `._` files.
  The updater drops the first part of every path, so anything else would be
  installed wrongly. The script checks the list of entries.
- The environments need the maintainer's approval for each run and accept
  only `desktop-v*` tags. The check that the commit is on `main` is in the
  tagged commit's own workflow, so it catches mistakes and not attacks.
- **All three environments must be made, with a reviewer and the tag rule,
  before the first tag is pushed.** GitHub makes a missing one by itself,
  without protection. The secrets are in the environments only. GitHub also
  finds those of the repository and the organisation, and then nobody is asked.
- Files go from job to job with GitHub's `actions/upload-artifact` and
  `actions/download-artifact`. Through a draft release, every job would need
  write access. The build's files can be downloaded from the run by anyone
  signed in to GitHub, so this workflow too waits for the trademark search.
- Any job of a run can upload files under any name. So each job gives the
  SHA-256 of its files as outputs, and the next jobs compare them
  (`release/check-files.mjs`). This doesn't protect from code that changes the
  files of its own job.
- Other than these and `actions/checkout`, only the runners' own tools are
  used: `rustup`, `node` and `gh`. The release workflows name the three actions
  by their commits.

**`latest.json`** has the version, the notes, the date and four entries. Each
has the file's permanent address under the tag, and its signature.

| Entry | File |
|---|---|
| `darwin-aarch64`, `darwin-x86_64` | The same `.app.tar.gz`, packed after stapling |
| `windows-x86_64` | The installer |
| `linux-x86_64` | The `.deb`. The plugin reports no new version without an entry, and its signature is there for people to check |

### 7.3 Going live

The maintainer tests the draft and publishes it. **`desktop-publish.yml`** runs
when a release is published, and does nothing unless its tag starts with
`desktop-v`. One run at a time, no secrets, write access:

1. It downloads the published files and checks every signature with the
   public key, because files can be changed while the release is a draft. The
   version, addresses and signatures in `latest.json` must be those of the
   files.
2. It refuses a version that is lower than the one in `desktop-stable`, or the
   same one with a different `latest.json`. It refuses a public key other than
   `update-key.pub` there, because apps in use only know the old key.
3. It replaces `latest.json` there.
4. It writes the text of that release, which is the download page: the link to
   the current version and the note about WebView2 (§5.3).

Every step can be repeated, so a run that failed halfway is started again.

- **The first time,** `desktop-stable` is created as a draft, gets
  `latest.json` and `update-key.pub`, and is then published.
- **If one of the two files is missing** from a published `desktop-stable`, the
  run stops. An upload that broke off can cause that. The maintainer puts the
  file back by hand, as the guide below describes. The workflow doesn't guess,
  because without the files it can't tell which version or key was there.
- **Desktop releases and `desktop-stable` are prereleases** in GitHub's sense,
  which can't become the repository's "latest". The workflow refuses a desktop
  release that isn't one.
- **GitHub's setting "immutable releases" must be off,** or `desktop-stable`
  could never be changed again. The workflow stops, before it changes anything,
  unless GitHub says that the new release and `desktop-stable` aren't immutable.
- **The git tag of `desktop-stable`** shows that it was live, also when the
  release was deleted or made a draft again. Then a missing file or release
  stops the run too.
- **The workflow file itself comes from the release's tag,** and only the
  scripts come from `main`. So whoever approves a release must look whether the
  tag's commit is on `main`.

Replacing `latest.json` is the moment when installed apps see the update. To
withdraw a bad version, publish a newer one. Nothing goes back.

`docs/desktop-release.md` describes this for the maintainer: creating the
key, the environments and secrets by name, a release, and what to do when a
certificate expires, the key is lost, or a run stops.

## 8. Testing

| What | How | Where |
|---|---|---|
| Settings, the 24-hour rule, the HTTPS and size limits, the version rules | Rust unit tests | Three platforms |
| Commands and their permissions | Rust tests with Tauri's mock runtime; a test that the capability file grants exactly the commands of §4.3 | Linux |
| Page: each state of the notice, keyboard, strings | Vitest with mocked commands | Linux |
| The release scripts: manifest, tag check, missing secret, licences | Their own tests, with made-up files | Linux |
| **Start:** the built app starts and logs `page ready` within 60 s, with no error in the log | A script; on Linux under `xvfb` | Three platforms |
| **Update:** below | A script | macOS, Windows |

**The update test** builds the app twice, as 0.1.0 and 0.1.1, with an update
key made for that run. It packs and signs them with the release scripts,
installs 0.1.0, serves 0.1.1 from the same machine and starts the app in a
mode that checks and installs without a click. It passes when the installed
app reports 0.1.1. Then each of these must leave 0.1.0 in place, **and the log
must have the expected error,** or an unrelated failure would pass too:

- a changed file
- the old file under a new number
- a signature without a version
- a signature of another key

That mode is a Cargo feature, `update-test`. It allows plain HTTP to the same
machine, so this test doesn't cover the HTTPS rule. Unit tests do, for the
address of `latest.json` and of the update file. They don't cover a redirect
to HTTP, which would need a local TLS server with a trusted certificate. The
HTTP client refuses one when `https_only` is set (`reqwest` 0.13.5,
`redirect.rs`).

The release workflow builds without features. It fails if the finished binary
contains the mode's marker text, or if the merged configuration has a
`dangerous…` option, `allowDowngrades`, or no `requireSignedVersion`.

**Not covered by any run:**

- Debian 12, macOS 12 and Windows 10. CI has Ubuntu 22.04, and the macOS and
  Windows versions that GitHub offers at that time.
- One of the two processors of the macOS app: CI runs on one kind of Mac.
- A Windows computer without WebView2, where the installer has to fetch it.
- An installation that breaks off on Windows, and an old app that macOS can't
  put back (§5.2). Unit tests check what the app then says, not the event.
- Real certificates, a real release, and going live (§1.1).

`make` targets: `desktop-lint`, `desktop-test`, `desktop-deny`, and
`desktop-dev` to run the app. `make lint`, `make test` and `make deny` stay as
they are.

## 9. Questions for the maintainer

The plan assumes the first answer in each, but questions 1 and 2 must be
answered before this can merge.

1. **May the Linux app use the system's WebKitGTK and GTK?** They are
   LGPL-2.1 or later. `CLEAN_ROOM.md` says that copyleft code is never linked
   into signxline binaries, and the app would link to them dynamically, as
   every Tauri app on Linux does. *Assumed: yes, as system libraries that we
   don't ship, like the C library.* The same goes for libdbus (AFL-2.1 or
   GPL-2.0 or later), which the app links to as well. This is why there is a
   `.deb`, which depends on the system's copies, and no AppImage, which would
   contain them.
   If no: no Linux app with Tauri. The choices are to leave Linux out or to
   look at Electron, which has LGPL parts of its own (FFmpeg).
2. **May `target-lexicon` be used?** Apache-2.0 WITH LLVM-exception isn't in
   the `CLEAN_ROOM.md` list. The exception only adds permissions. It is a
   build tool for Linux and isn't in the app. *Assumed: yes, as an exception
   for this one crate in `src-tauri/deny.toml`.* It isn't added before the
   answer, so the Linux licence check is red until then. If no: the same as
   for question 1.
3. **Which certificates, and when?** An Apple Developer Program membership,
   and a Windows certificate with its provider. *Assumed: not yet. The plan
   ends with the workflow ready and refusing to run.*
4. **Is `io.github.occupysaas.signxline` the right identifier?** It can't be
   changed after the first release without cost.
5. **Is a notice enough on Linux,** instead of an update in place (§5.3)?
   *Assumed: yes.*
6. **Is it right that the automatic check is on by default?** *Assumed: yes,
   because security fixes must reach people. It is shown and can be turned
   off.*
7. **May `apps/desktop` be a workspace of its own** (§3), although the brief
   and the roadmap expect one workspace? *Assumed: yes.*
8. **Does the `CLEAN_ROOM.md` list count for a package as a whole?** Two
   packages under listed licences contain a piece of somebody else's code with a
   text that isn't in the list: `@tauri-apps/api` has a copy of `tslib` (0BSD,
   no conditions), and `tao` has names of keys from a W3C specification (W3C
   Software License). *Assumed: yes, the package's own licence counts. Both
   texts are in the notices.* If no: the page can do without the first. Without
   the second there is no Tauri.

**Also needed from the maintainer.** None of this blocks the merge. The last
three come before the first release:

- A yes to Tauri 2 and Vue 3 (§2). The brief asks to confirm both here.
- The three GitHub environments, each with a reviewer and the tag rule (§7.2).
- The update key (§5.4).
- The repository's setting "immutable releases" stays off (§7.3).

## 10. Sources

- Tauri 2 documentation, read 2026-12-03: prerequisites, updater, macOS and
  Windows signing, GitHub pipelines, AppImage, WebDriver.
- Source of `tauri-plugin-updater` 2.14.1 (Apache-2.0 OR MIT): `config.rs`
  and `updater.rs`, for §5.3 and §5.4.
- Source of the Tauri command line 2.13.0, `signer/sign.rs`, for §7.2.
- A trial resolve and `cargo deny check` of the Rust packages in §6.

Nothing here concerns DocuSign's behaviour, so there is no entry in
`decisions.md`, and D-0410 to D-0419 stay free. No DocuSign account, web app,
signing page or email was observed.
