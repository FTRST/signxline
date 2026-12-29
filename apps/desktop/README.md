# The signxline desktop app

This folder has the desktop app for Linux, macOS and Windows. Today it is
only a shell. It starts, shows its version and its licence texts, and has the
code that will keep a release up to date. It can't open or sign documents
yet. That comes with the next plans (see
[docs/paths](../../docs/paths/README.md), track D).

There is no release of it. The only way to get it is to build it. Such a
build doesn't look for updates, and says so in its window.

It is made with [Tauri 2](https://tauri.app). The program is in Rust. The
window shows a page made with Vue and TypeScript, in the web view that the
system has. The design and its reasons are in the
[spec](../../docs/superpowers/specs/2026-12-03-signxline-plan-4.1-desktop-shell-design.md).

Releases are made by the maintainer, as
[docs/desktop-release.md](../../docs/desktop-release.md) describes.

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
| `make desktop-start-test` | Starts the built app and checks that its page works |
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

CI runs all of this in `.github/workflows/desktop.yml`, and the packages, the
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
in a folder of their own, `src-tauri/target/update-test`.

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
| `src-tauri/src/` | The program: `lib.rs` starts it, `commands.rs` has what the page can call, `update.rs` the updates, `settings.rs` and `log.rs` the two files it writes |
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
- **A command takes as little as possible.** The page will show content from
  documents that nobody can trust. So `open_download_page` takes no address,
  and the page can't choose it. `install_update` takes the version the user
  agreed to, only so that it can refuse another one: it installs what the app
  found itself, never what the page names.
- **The content policy in `tauri.conf.json` stays strict.** Nothing is loaded
  from the network, and there is no inline script.
- **The app makes no request except the check for updates,** until Plan 4.6.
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
