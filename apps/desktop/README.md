# The signxline desktop app

This folder has the desktop app for Linux, macOS and Windows. It opens a PDF
from the computer, lets you fill it in and sign it, and saves a flattened copy,
all [without a network](#what-it-does). If you [connect it to a signxline
server](#the-server), it can also send the PDF to others for signature. What is
still to come is in [docs/paths](../../docs/paths/README.md), track D.

There is no release of it. The only way to get it is to build it. Such a
build doesn't look for updates, and says so in its window.

It is made with [Tauri 2](https://tauri.app). The program is in Rust. The
window shows a page made with Vue and TypeScript, in the web view that the
system has. The design and its reasons are in three specs: one for the
[shell](../../docs/superpowers/specs/2026-12-03-signxline-plan-4.1-desktop-shell-design.md),
with the updates and packages, one for
[filling and signing](../../docs/superpowers/specs/2026-12-27-signxline-plan-4.2-offline-fill-sign-design.md),
and one for the
[server](../../docs/superpowers/specs/2026-12-31-signxline-plan-4.6-server-connection-design.md).

Releases are made by the maintainer, as
[docs/desktop-release.md](../../docs/desktop-release.md) describes.

## What it does

None of this uses the network. As long as you connect no server, the app's only requests
are for its updates: the check, and the download when you install one. A build of your own
makes neither.

1. **Open a PDF:** with the button, by dropping it on the window, from the file
   manager, or as the only argument on the command line. The packages offer the
   app for PDFs, and don't make it the standard program for them.
2. **Fill it in.** The form fields of the file can be filled in where they are. Text, a
   date, a check mark, a signature and initials can also be put anywhere on a page.
3. **Sign.** Type or draw a signature and initials. The app keeps them until it ends.
4. **Save a signed copy,** with a [seal](#the-seal-key) if you have a seal key. The app
   never replaces the original.

What to know about the copy:

- **It can't be filled in again.** The form fields are gone, and what was in them is
  drawn on the page, in the app's own fonts and not in those of the file. So keep the
  original.
- The scripts and embedded files of the original are gone too, and so is its claim to be
  PDF/A or PDF/UA, if it had one. Links stay. If the original was encrypted but opened
  without a password, the copy isn't encrypted.
- **Text looks a little different in it.** The window shows it in the fonts of the system,
  and a long text no smaller than a short one. The copy has the app's own fonts, and a text
  that is too long for its place gets smaller, down to 6 points. So lines can break
  elsewhere, and what you have to scroll to on the screen is there in the copy. Look at the
  copy before you pass it on. A text that is still too long at 6 points stops the save, and
  is marked.
- It can have at most 16 MiB of text, with the names of the fields, and 256 MiB of images,
  each counted once for every place where it is drawn. The app refuses to save more, and
  nothing is lost then.
- The app writes Latin, Greek, Cyrillic and Hebrew letters. It doesn't save a copy
  with a text that it can't draw, and marks that text.

The app never installs an update over work that isn't saved. From the click on "Install and
restart" on, also during the download, nothing can be changed in the document, nor in one
that is opened then, until the app starts again or the update ends without being installed.

The app keeps no drafts. It asks before it closes over work that isn't saved, but it
can't ask when the system ends it. macOS does that when you log out, and when you choose
Quit in the Dock.

The app refuses some files, and says why: those that need a password, are signed
already, have layers, are larger than 256 MiB, are too complex, or have something in
them that it can't draw. It also refuses a file that is damaged or isn't a PDF.

A signature here is an image on the page. The app makes no claim about what a
signature or a seal means in law.

### The seal key

A seal is a digital signature of the whole copy, in the format PAdES B-B. With it, a PDF
viewer can tell whether the copy was changed later. For that, the app needs a seal
key: a private key and its certificate. There are two ways to one:

- **Make one in the app.** Its certificate is self-signed, so nobody else vouches for the
  name in it, and viewers show the seal as made by an unknown signer. Such a seal
  shows that the copy is unchanged, not who made it. The certificate is valid for three
  years.
- **Import one** from a PKCS#12 file (`.p12` or `.pfx`) or a PEM file. Only ECDSA keys on
  the curves P-256 and P-384 work, no RSA keys.

The app asks for the passphrase of the key at each seal, and never stores it. **Nobody
can recover a passphrase.** If it is lost, the key is of no use any more. Copies that
were sealed before stay as they are.

The time in the seal is that of the computer's clock. There is no timestamp from
anyone else, because that needs the network.

The key is in the file `seal-key.p12`, encrypted with the passphrase, and its
certificate beside it in `seal-key.pem`:

| Platform | Folder |
|---|---|
| Linux | `~/.local/share/io.github.occupysaas.signxline` |
| macOS | `~/Library/Application Support/io.github.occupysaas.signxline` |
| Windows | `%APPDATA%\io.github.occupysaas.signxline` |

If the two don't belong together, or the certificate is missing, the app writes it again when
you seal a copy. It doesn't seal then: it shows whose key it is, and asks you again. It does
the same if another instance of the app has replaced the key since it was shown. There can be
one on macOS (`open -n`) and on Linux without a session bus. There may also be one if you are
logged in twice, which depends on the system. The app never saves a copy over one of these
files.

**Exporting the key is the backup.** The exported file has the same passphrase. Make one
before you delete that folder, and before you remove the app on Windows: its
uninstaller offers to delete the application data, and **the seal key goes with it**.

### The server

**Connecting.** You need the address of the server and an integration key, which is not a
secret. The server's console shows both under "Connect the desktop app". If there is no key yet,
an operator makes one for everybody in an account:

```bash
signxline integration-key create --account <ACCOUNT> --name "Desktop app" --scope signature \
  --redirect-uri http://127.0.0.1:47811/callback \
  --redirect-uri http://127.0.0.1:47812/callback \
  --redirect-uri http://127.0.0.1:47813/callback
```

Don't give this key a client secret. The app can't keep one, and then couldn't log in. It
opens your browser for the login and never sees your password. You log in again after 30
days. The address must begin with `https://`, except for a server on the same computer.

**Sending.** The app sends the copy that it would save, with what you filled in and without
a seal. The server seals the document once all have signed. You add up to 20 signers and
place their fields. If an answer of the server is lost, the document is listed as one that
may have been sent, and the app asks before it sends another. It never deletes a draft on the
server; you can do that in the server's console, and then take it off the app's list.

**Afterwards.** "Sent documents" has everything that you sent with this login, newest first,
also from the console or another computer. It says why somebody declined, and when a document
is completed, you can save the sealed file. A server older than 0.2.0 can't tell what was sent
elsewhere. With one, the list has what this app sent from this computer, up to 1,000 documents.

What the app keeps, in the folder of the [seal key](#the-seal-key):

| What | Where |
|---|---|
| Server, key, account, your name, email address and user ID there | `connection.json` |
| Which documents were sent: server, account, your user ID there, document ID, time, and whether it is known to be sent | `sent.json` |
| The login | the system's password store: the Credential Manager on Windows, the Keychain on macOS, the Secret Service (GNOME Keyring, KWallet) on Linux |

- Without a password store, or if it is locked, the login lasts until the app ends. It is never
  written to a file.
- The password store protects the login from other users of the computer, and from somebody who
  gets a copy of the folder. It doesn't protect it from other programs that you run.
- "Disconnect" removes the login from this computer. The server has no way to be told, so
  there it ends by itself, at the latest 30 days after you logged in.
- If the app is open twice, only the first one can use the server.

### How it reads a PDF

A PDF can come from anybody, so the app itself never parses one. For each step it
starts itself once more as a worker (`--pdf-worker`), which gets the bytes of the file, does
one thing and ends. If a file crashes a worker or makes it hang, the app says that the
file can't be used, and goes on. The limits of a worker depend on the platform:

| | Linux | macOS | Windows |
|---|---|---|---|
| Ends after a deadline (20 s for a page, 60 s to open, 120 s to make or check a copy) | yes | yes | yes |
| 60 s of processor time | yes | yes | no |
| Can't write files, open others or start a process | yes | yes | no |
| 2 GiB of memory | yes | no | no |

So on Windows only the deadline stops a worker, and on macOS and Windows nothing limits
its memory.

## What you need

On every platform:

- **Rust**, installed with [rustup](https://rustup.rs). The version is in the
  root's `rust-toolchain.toml`.
- **Node** 22.12 or later, with npm. The version that counts is `engines` in
  `package.json`.
- **make**.

On Linux, the compiler and the development packages of the system's
libraries. On Ubuntu and Debian:

```bash
sudo apt-get install build-essential pkg-config \
  libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev xvfb
```

On macOS, Apple's command line tools:

```bash
xcode-select --install
```

On Windows:

- Microsoft's C++ build tools, with "Desktop development with C++"
- WebView2, which Windows 11 includes
- a Bash for the `make` commands. CI uses the one that comes with Git.

Two commands need one more tool each. To make packages, and for the update
test:

```bash
cargo install --locked cargo-about --version 0.9.3 --features cli
```

For `make desktop-deny`:

```bash
cargo install --locked cargo-deny
```

The server needs no Node, none of the system packages and no `cargo-about`.
The app is a Cargo workspace of its own, so `make lint`, `make test` and
`make deny` never build it.

## Running it

From the root of the repository:

```bash
make desktop-dev
```

This installs the npm packages if needed, builds the app and opens its
window. A change of the page shows at once. After a change of the Rust code,
the app is built and started again.

The app writes a log, `signxline.log`, into this folder:

| Platform | Folder |
|---|---|
| Linux | `~/.local/share/io.github.occupysaas.signxline/logs` |
| macOS | `~/Library/Logs/io.github.occupysaas.signxline` |
| Windows | `%LOCALAPPDATA%\io.github.occupysaas.signxline\logs` |

## Commands

All of them are run from the root of the repository.

| Command | What it does |
|---|---|
| `make desktop-dev` | Runs the app, with live reload of the page |
| `make desktop-lint` | `cargo fmt --check`, clippy with warnings as errors, and the type check of the page |
| `make desktop-test` | Tests of the Rust code, the page and the release scripts |
| `make desktop-deny` | Licences, advisories and sources of the Rust packages, and licences of the npm packages |
| `make desktop-page` | Builds the page into `dist` |
| `make desktop-notices` | Collects the licence texts that come with a package |
| `make desktop-package` | Makes the packages for this platform |
| `make desktop-start-test` | Starts the built app and checks that its page works, and that it opens a PDF |
| `make desktop-server-test` | Logs in to a real server, sends, signs and downloads. `SIGNXLINE_BIN` is the path of the `signxline` program |
| `make desktop-update-test` | Builds two versions and tries updates, see [below](#the-update-test) |

Before a pull request, run the first three checks:

```bash
make desktop-lint
make desktop-test
make desktop-deny
```

- Without a screen on Linux, for example over SSH, start the tests with
  `xvfb-run -a make desktop-test`.
- To run `cargo` yourself in `src-tauri`, run `make desktop-page` before. The
  page is put into the program when it is compiled.

CI runs the test with a server in `.github/workflows/desktop-server.yml`, all the rest in
`.github/workflows/desktop.yml`, and the packages, the
start test and the update test on all three platforms. What is in
`src-tauri/tests` runs on Linux only.

### Packages

```bash
make desktop-package
make desktop-start-test
```

The packages are in `src-tauri/target/release/bundle`: a `.deb` on Linux, an
app and a `.dmg` on macOS, an installer on Windows. They are for trying out.
They aren't signed, and they don't update themselves.

On macOS, sign the app for your own computer only ("ad hoc"), because Macs
with an Apple processor don't start unsigned apps:

```bash
make desktop-package \
  DESKTOP_PACKAGE_ARGS="--config src-tauri/tauri.ad-hoc.conf.json"
```

The start test takes another program with `DESKTOP_EXECUTABLE`. On Windows it
needs the whole name:

```bash
make desktop-start-test \
  DESKTOP_EXECUTABLE=src-tauri/target/release/signxline-desktop.exe
```

Close signxline before this test on macOS and Windows. There the tested app
writes to the same log as any other one. On Windows, a running signxline would
also take the starts of the test, and the tested app would end at once.

On Linux, the test needs `/usr/bin/dbus-daemon`, which is in the package `dbus`.
It starts a session bus of its own with it, so signxline can stay open.

### The update test

`make desktop-update-test` builds the app twice, as 0.1.0 and 0.1.1, with
update keys that are made for this run. It installs 0.1.0 and offers it
0.1.1 from the same computer. Then it offers four bad updates, and the app
must refuse each of them for the right reason. The builds take long. They are
in a folder of their own, `src-tauri/target/update-test`. On GitHub, the test stops
after 30 minutes and lists what was running, because a job that reaches its own
limit can end without a log.

- **On Windows, it installs signxline for the current user, and removes it at
  the end.** There is no other way to test the real installer. It refuses to
  start if signxline is installed. Don't install signxline while it runs, and close
  one that you have built yourself: it would take the starts of the test.
- **On macOS,** it installs into a temporary folder. What the web view keeps
  in `~/Library` stays there.
- **On Linux,** the app doesn't install updates. The test only checks that
  the app finds the new version and changes nothing. It uses a temporary
  folder.

With `UPDATE_TEST_KEEP=1` before the command, the temporary folder stays, so
that you can look at what the last case left.

The apps of this test take updates without HTTPS and without a click. Never
give one to anybody.

## Where things are

| Path | What it is |
|---|---|
| `src/` | The page. `App.vue` is the window, `api.ts` calls the Rust side, and `strings.ts` has all texts |
| `src/document/`, `src/sign/`, `src/save/`, `src/settings/` | The open document with its fields, the signature editor, the dialog for saving, and the seal key |
| `src/server/` | The connection, sending, and the list of sent documents. `types.ts` has what both sides say to each other |
| `src-tauri/src/` | The program: `lib.rs` starts it, `commands.rs` has what the page can call, `update.rs` the updates, `settings.rs` and `log.rs` the settings and the log |
| `src-tauri/src/document.rs`, `save.rs`, `seal_key.rs`, `arrivals.rs` | The open document, the signed copy, the seal key, and files that come from outside |
| `src-tauri/src/server/` | The login, the requests to the server, and the records of what was sent |
| `src-tauri/src/worker*.rs` | The worker that reads PDFs, its limits, and how the app talks to it |
| `src-tauri/installer.nsh` | What the Windows installer does beside Tauri's own steps |
| `src-tauri/build.rs` | The list of the commands |
| `src-tauri/capabilities/main.json` | What the page may call |
| `src-tauri/tests/security.rs` | Tests of what the page may do |
| `src-tauri/tauri.conf.json` | The configuration of every build |
| `src-tauri/tauri.*.conf.json` | What is added to it: for packages, for releases, for the update test, and for macOS without a certificate |
| `src-tauri/deny.toml` | The licence policy: the root's, for the platforms of the app |
| `src-tauri/icons/` | The icon. `icon.svg` is the source of the others |
| `release/` | The scripts for licences, packages, tests of the built app, and releases |
| `release/signer/` | Tauri's command line alone, for the job that signs updates |
| `dist/`, `src-tauri/gen/`, `src-tauri/permissions/`, `src-tauri/target/` | Made by the builds, and not in git |

Each script in `release/` says at its top what it does and how it is called.
Its test is beside it, as `<name>.test.mjs`.

## Rules for changes

- **The page only displays.** Files, keys, the network and documents belong
  to the Rust side. The page asks for them with a command, and each command
  is listed by its name. The page gets no permission of Tauri or of a plugin.
- **A PDF is only read in a worker,** never in the app itself. A worker gets bytes,
  never a path.
- **A command takes as little as possible.** The page shows content from
  documents that nobody can trust. So `open_download_page` takes no address,
  and the page can't choose it. `install_update` takes the version the user
  agreed to, only so that it can refuse another one: it installs what the app
  found itself, never what the page names.
- **The content policy in `tauri.conf.json` stays strict.** Nothing is loaded
  from the network, and there is no inline script.
- **Without a server, the app makes no request except for its updates:** the check, and
  the download when the user installs one. With one, it asks only that server, and only
  when the person does something. Every request to it goes through `server/connection.rs`.
- **No token goes to the page, the log or a file.**
- **Texts for people are in `src/strings.ts` only.** A test looks for others
  in the `.vue` files.
- **The log has no path, no file name and nothing from a document.** Name an
  error by its kind. Whatever the page can cause needs a limit, or it could
  push everything else out of the log.
- **The page works with the keyboard alone and with a screen reader,** in a
  light and a dark theme.
- **No `unsafe` in our Rust code.** The compiler refuses it.
- **Every Rust and npm package has a licence from the list in
  [CLEAN_ROOM.md](../../CLEAN_ROOM.md).** `make desktop-deny` checks it, also
  for build tools. The licence texts of what is in the app come with each
  package of the app, and `make desktop-notices` fails if one is missing.
- **The scripts in `release/` use Node's own modules only.**
- **No real key, certificate or password** is in the repository, a test or a
  log. The tests make their own keys when they run.

## Adding a command

A command is a Rust function that the page can call. The lists in steps 2 to
4 are in alphabetical order. For a command `do_something`:

1. **`src-tauri/src/commands.rs`:** write the function with
   `#[tauri::command]`. Use `#[tauri::command(async)]` if it waits for the
   disk, so that the window doesn't stop. Return an error that has no path
   in it. If it logs something, use one of the limits in `PageLog`.
2. **`src-tauri/src/lib.rs`:** add `commands::do_something` to
   `generate_handler!` in `configure`.
3. **`src-tauri/build.rs`:** add `"do_something"` to `COMMANDS`. Without this
   list, Tauri would let the page call everything.
4. **`src-tauri/capabilities/main.json`:** add `"allow-do-something"`, with
   hyphens. The build makes this permission from the list in `build.rs`.
5. **`src/api.ts`:** add a function `doSomething` with its types. This is the
   only file that imports `@tauri-apps/api`. An argument `file_name` in Rust
   is `fileName` here.
6. **`src/strings.ts`:** add the text for the case that it fails. The errors
   of the Rust side are for developers, and the page doesn't show them.
7. **`src-tauri/tests/security.rs`:** if the command takes arguments, add
   them to `args`. If its normal answer in a test is an error, as for the two
   update commands, say so in `assert_allowed`. Add a test for its answer,
   like `commands_answer`.
8. Test the page with the command's name in the mocked answers, as in
   `src/App.test.ts`.

Then run `make desktop-lint` and `make desktop-test`. `tests/security.rs`
checks that:

- the lists in `lib.rs`, `build.rs` and `main.json` have the same commands,
  and the page may do nothing else
- each command answers in the app's window
- each one is refused from another window and from another address
- the commands of Tauri and of the plugins are refused

It can't check whether a command does too much. So describe in the pull
request what the worst page could do with it.
