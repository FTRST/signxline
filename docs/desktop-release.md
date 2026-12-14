# Releasing the desktop app

This guide is for the maintainer. It describes what to set up once, how to
make a release, and what to do when something goes wrong.

**No release has been made yet.** The workflows were tested as far as that is
possible without keys. Signing and notarising with real certificates, a real
release and going live have never run. For Windows, no provider for the
signature is chosen, so the release workflow can't finish today. There is no
release for one platform alone: the draft needs the files of all three.

The reasons for all of this are in sections 5 and 7 of the
[spec](superpowers/specs/2026-12-03-signxline-plan-4.1-desktop-shell-design.md).

## How it works

1. You push a tag `desktop-v<version>`. The workflow **Desktop release**
   (`desktop-release.yml`) builds the app for the three platforms, signs it
   and makes a draft release. You approve each job that gets a secret.
2. You test the draft, write what is new, and publish it.
3. The workflow **Desktop publish** (`desktop-publish.yml`) checks the
   published files once more and puts `latest.json` into the release
   `desktop-stable`. Installed apps look only there. From this moment they
   see the new version.

Some words that are used below:

- **Update key:** signs every update. Its public part is built into the app,
  and the app refuses an update that wasn't signed with the private part. It
  has nothing to do with the certificates of Apple and Windows. Tauri's
  command line makes it, in the format of a tool called minisign.
- **Certificate:** shows macOS or Windows who made a program.
- **Notarising:** Apple scans the signed app and confirms it. Without that,
  macOS doesn't open a downloaded app in the normal way.
- **`desktop-stable`:** a release that is never replaced. It has two files:
  `latest.json`, which says which version is the newest, and
  `update-key.pub`, the public part of the update key. Its page is the
  download page that the app opens.

## Before the first release

Do this once, in this order, and all of it before you push any tag that
starts with `desktop-v`.

### 1. The trademark search and the open questions

- The trademark search of the
  [roadmap, section 9.1](superpowers/specs/2026-11-06-signxline-roadmap-design.md#91-further-calls-from-the-design-review),
  must be done. Already the first run makes files public: anyone who is
  signed in to GitHub can download what its jobs hand to each other.
- Answer the
  [questions of the spec](superpowers/specs/2026-12-03-signxline-plan-4.1-desktop-shell-design.md#9-questions-for-the-maintainer).
  Look at question 4 once more. The identifier
  `io.github.occupysaas.signxline` can't be changed after the first release
  without cutting people off from their settings and data.
- Choose the provider for the Windows signature, see
  [below](#windows-the-environment-desktop-windows).

### 2. Immutable releases must be off

GitHub has a setting "immutable releases". With it, a release can't be
changed any more once it is published. `desktop-stable` must be changed for
each version, and its address is built into every app. If it is ever
published while the setting is on, installed apps can't be updated again.

- Switch the setting off for the repository, in its settings under
  "Releases". Make sure that the organisation doesn't switch it on for all
  its repositories. Leave both off.
- Look at both again right before you publish the first release, and before
  you start a first run of "Desktop publish" again.

The workflow looks at this too, but it can't read the setting. It only sees
whether the new release became immutable, so how the setting was when you
published that release. It doesn't see a change after that.

### 3. The tags

**Never make a tag or a release `desktop-stable` by hand.** The workflow makes
both, the first time. If the tag is already there, it takes the release for
one that was live and lost, and stops. The only exception is
[putting a lost one back](#desktop-stable-was-deleted).

A tag `desktop-v…` starts a release, and everybody who may write to the
repository can push one. So make a ruleset for tags in the repository's
settings:

- It applies to tags that match `desktop-v*`. Don't use `desktop-*`: the
  workflow's own token must be able to make the tag `desktop-stable`.
- It restricts creating, updating and deleting these tags.
- Only you, or the role that you have, may bypass it.

### 4. The three environments

An environment is a place for secrets that a job gets only after somebody has
approved it. Make these three in the repository's settings, under
"Environments", with exactly these names:

- `desktop-macos`
- `desktop-windows`
- `desktop-update-key`

Set up each of them in the same way:

1. **Required reviewers:** yourself, or whoever may approve a release. If you
   are the only one, leave "Prevent self-review" off, or nobody could approve
   a run that you started.
2. **Administrators may not bypass the rules:** switch off "Allow
   administrators to bypass configured protection rules".
3. **Deployment branches and tags:** choose "Selected branches and tags", and
   add one rule, for a tag, with the name pattern `desktop-v*`. No rule for a
   branch.

**The environments must be there before the first tag is pushed.** If one is
missing, GitHub makes it by itself when a job asks for it, without a reviewer
and without a tag rule.

**The secrets go into the environments only.** Never put one into the
secrets of the repository or of the organisation. GitHub finds them there
too, and then nobody is asked.

Nothing checks these settings automatically. Look at them again before each
release.

## The update key

Whoever has this key and its password can sign updates that installed apps
accept. It can't be revoked, and it can't be replaced in apps that are
installed. Without it, installed apps can never be updated again. So take
your time for this part.

- Only you make it and have it. No contributor, no AI agent and no workflow
  makes it or sees it, other than the job `sign-updates`.
- Never put the private key or the password into a chat, an issue, an e-mail
  or a file in the repository. Never use a shared computer.

### Making it

Use a computer that only you use, with an encrypted disk. Install Tauri's
command line first, with the versions of the lock file:

```bash
cd apps/desktop
npm ci --ignore-scripts
```

Then disconnect the computer from the network, and stay disconnected until
both copies are made and tried, as below. Make the key in the same folder. The
files go outside the repository:

```bash
npm run tauri -- signer generate --write-keys "$HOME/signxline-update.key"
```

It asks for a password. Use a long one from a password manager. An empty one
would be accepted, so don't just press Enter. Don't use the option
`--password`, because the shell keeps what you type, and not `--ci`, which
makes a key without a password.

There are two files now:

- `signxline-update.key`: the private key
- `signxline-update.key.pub`: the public key, one long line. This part is no
  secret.

### Keeping it

1. Copy both files to two storage devices that are never connected
   otherwise, for example two USB sticks. Keep them in two places.
2. Keep the password in another place than the key, also twice. Without the
   password, the key is worth nothing, also for you.
3. Try each copy, with the commands below. A copy that was never tried may
   not be one. Disconnect the computer whenever you try one again later.

Set the folder of the copy:

```bash
copy=/path/to/the/copy
```

Type the password. It isn't shown:

```bash
read -rs TAURI_SIGNING_PRIVATE_KEY_PASSWORD
```

Sign a file and check the signature, in `apps/desktop`:

```bash
export TAURI_SIGNING_PRIVATE_KEY_PASSWORD
echo test > "$HOME/key-test.txt"
npm run tauri -- signer sign --private-key-path "$copy/signxline-update.key" \
  --app-version 0.0.1 "$HOME/key-test.txt"
unset TAURI_SIGNING_PRIVATE_KEY_PASSWORD
node release/verify.mjs --pubkey "$(cat "$copy/signxline-update.key.pub")" \
  --version 0.0.1 "$HOME/key-test.txt"
```

The last command prints `ok:` and the name of the file. Delete
`key-test.txt` and `key-test.txt.sig` afterwards.

When the secrets are in GitHub ([below](#the-update-key-the-environment-desktop-update-key))
and both copies are tried, delete the private key from the computer.

### Filling in the public key

Put the one line of `signxline-update.key.pub` into
`apps/desktop/src-tauri/tauri.release.conf.json`, as the value of `pubkey`,
which is empty now. No space and no line end may be in it. Then, in
`apps/desktop`:

```bash
node release/check-config.mjs
```

It prints `release configuration ok`. Make a pull request with this one
change, and let somebody review it. Compare the line on GitHub with your file
again before you merge.

After the first release, this line must never change. The workflow refuses to
go live with another key.

## The secrets

Each secret is in one environment. The names must be exactly these. You can
add a secret on the page of the environment, or with `gh`, which takes it
from a file, so that it is never on the screen:

```bash
gh secret set NAME --env ENVIRONMENT --repo occupysaas/signxline < FILE
```

Without `< FILE`, `gh` asks for the text and doesn't show it.

GitHub never shows a secret again. If one is missing, the job stops before it
builds anything, and names it. A wrong one is only found when it is used.

### macOS: the environment `desktop-macos`

You need a paid membership in the Apple Developer Program.

**The certificate.** It must be of the type "Developer ID Application". Others
are for the App Store or for testing. Only the holder of the Apple account
can make it.

No file of the following steps may be in the repository, or in a folder that
is copied to a cloud.

1. On a Mac, make a certificate signing request with the app Keychain Access.
   This also makes the private key, which stays on that Mac.
2. On Apple's developer site, under "Certificates", make a new certificate of
   that type with the request. Download it and open it, so that it gets into
   the keychain.
3. In Keychain Access, export the certificate together with its private key
   as a `.p12` file. Give it a password.
4. Turn the file into text:

   ```bash
   openssl base64 -A -in certificate.p12 -out certificate-base64.txt
   ```

**The App Store Connect API key.** The workflow uses it to send the app to
Apple for notarising. In App Store Connect, under "Users and Access" and
"Integrations", make a team key with the role "Developer". The `.p8` file can
be downloaded once only. An individual key doesn't work here, because it has
no issuer.

| Secret | What it is |
|---|---|
| `APPLE_CERTIFICATE` | The content of `certificate-base64.txt` |
| `APPLE_CERTIFICATE_PASSWORD` | The password of the `.p12` file |
| `APPLE_SIGNING_IDENTITY` | The name of the certificate, like `Developer ID Application: <name> (<team>)`. On the Mac with the certificate, `security find-identity -v -p codesigning` shows it |
| `APPLE_API_ISSUER` | The issuer ID, above the list of the team keys |
| `APPLE_API_KEY` | The ID of the key, from the same list. Not the key itself |
| `APPLE_API_KEY_P8` | The key: the whole text of the `.p8` file, with its first and last line |

Delete `certificate-base64.txt` as soon as the secret is in GitHub. It is the
certificate with its private key, and only the password protects it. Keep the
`.p12` and the `.p8` file offline, or delete them too. Both can be replaced,
other than the update key.

### Windows: the environment `desktop-windows`

**This isn't ready.** Somebody has to decide first:

- which provider the certificate comes from, and what it costs
- which name it has. Windows shows it as the publisher.
- where its private key is. It is on hardware or with a cloud service. The
  workflow runs on GitHub's computers, where nobody can plug in a device, so
  it needs a service that can be called from there.

Then a pull request has to change:

- `apps/desktop/release/sign-windows.ps1`: its last line becomes the call of
  the provider's program. The comment above it says what the call must do.
- `.github/workflows/desktop-release.yml`, job `build-windows`: the names of
  the secrets, in the two steps "Check that all secrets are there" and "Sign
  and package the app". If the provider's program isn't on GitHub's
  computers, also a step that installs it, before the secrets are there.
- `apps/desktop/release/workflows.test.mjs` and
  `apps/desktop/release/sign-windows.test.mjs`, which compare all of this
- this section

| Secret | What it stands for |
|---|---|
| `WINDOWS_SIGNING_CERTIFICATE` | Which certificate it is |
| `WINDOWS_SIGNING_TOKEN` | What proves to the provider that we may use it |

Both names are placeholders. The provider may need others, or more of them.
Until then, the script stops with "no signing provider is configured", also
if the two secrets are there.

### The update key: the environment `desktop-update-key`

| Secret | What it is |
|---|---|
| `TAURI_SIGNING_PRIVATE_KEY` | The whole content of `signxline-update.key` |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Its password |

This is the only time that the private key is on a computer with a network.
For the key itself, use `gh` with the file. Then it isn't in the clipboard:

```bash
gh secret set TAURI_SIGNING_PRIVATE_KEY --env desktop-update-key \
  --repo occupysaas/signxline < "$HOME/signxline-update.key"
gh secret set TAURI_SIGNING_PRIVATE_KEY_PASSWORD --env desktop-update-key \
  --repo occupysaas/signxline
```

## Making a release

The examples are for version 0.1.0.

### 1. The version

A version has three numbers. There are no beta versions. It must be higher
than the last one, and a number that was published is never used again.

1. Change `version` in `apps/desktop/src-tauri/Cargo.toml`. For the first
   release, 0.1.0 is already there.
2. Bring the lock file up to date, in `apps/desktop/src-tauri`:

   ```bash
   cargo update --workspace
   git diff Cargo.lock
   ```

   Only the version of `signxline-desktop` may have changed.
3. Make a pull request with the two files, and merge it when all checks of
   the workflow "Desktop" are green.

### 2. The tag

Look at the settings once more: the three environments, the ruleset, and
immutable releases. Then, in a clone whose `origin` is this repository:

```bash
git fetch origin
git log -1 origin/main
```

This must be the commit that you want to release, with the new version in it.
Check the tag's name and the configuration in `apps/desktop`, with that
commit checked out:

```bash
node release/check-tag.mjs desktop-v0.1.0
node release/check-config.mjs
```

The first one prints the version, and the second one
`release configuration ok`. Then push the tag:

```bash
git tag desktop-v0.1.0 origin/main
git push origin desktop-v0.1.0
```

### 3. Approving the jobs

The run is on the page "Actions", under "Desktop release". These jobs wait
for you, each on its own:

| Job | Environment | When |
|---|---|---|
| `build-macos` | `desktop-macos` | after `check` |
| `build-windows` | `desktop-windows` | after `check` |
| `sign-updates` | `desktop-update-key` | after all three builds |

**Before each approval, look whether the tag's commit is on `main`.** The
workflow file itself comes from that commit. Somebody who can push such a tag
could have changed the file, with all its checks. So a green job `check`
doesn't prove anything here, and your look does.

Copy the commit from the page of the run, and put it into the second line:

```bash
git fetch origin main
git merge-base --is-ancestor COMMIT origin/main && echo "on main"
```

If it doesn't print `on main`, reject the job, delete the tag, and find out
who pushed it. Also reject a run that you didn't expect.

A job that nobody approves for 30 days fails.

When all jobs are done, there is a draft release "signxline desktop 0.1.0".
Only people who may write to the repository see it.

### 4. Testing the draft

Download the files from the page of the draft with a browser, as your users
will. Then the system checks them like any other download. On Linux, this
shows whether they are whole:

```bash
sha256sum --check --ignore-missing SHA256SUMS
```

On each platform, best on a computer that never had signxline:

- **macOS:** open the `.dmg`, drag the app to "Applications" and start it
  from there. macOS may ask whether you want to open a downloaded app. It
  must not say that it can't check it.
- **Windows:** start the `-setup.exe`. It must not ask for an administrator.
  Look which publisher Windows shows, if it shows one.
- **Ubuntu or Debian:** `sudo apt install ./signxline_0.1.0_amd64.deb`, and
  start "signxline" from the menu.

In the app, look at the version, the licence texts, and the keyboard. Press
"Check for updates":

- Before the first release, it says that the check did not work. There is no
  `desktop-stable` yet, so this is right.
- Later, it says that you have the newest version, because the draft isn't
  live.

If there is an older version, also install the new one over it.

The update itself can't be tried with a draft. The
[update test](../apps/desktop/README.md#the-update-test) does that with
builds of its own.

If something is wrong, delete the draft on its page and then the tag. Delete
the run too, on the page "Actions". Until then, anyone who is signed in to
GitHub can download its files, with a good update signature for this number.
Then you may use the number again. If the fault was about security, take a
higher one:

```bash
git push origin --delete desktop-v0.1.0
git tag --delete desktop-v0.1.0
```

### 5. Writing what is new

Edit the text of the draft. Write what is new above the list of the files.
The app shows only a link to this page.

- Leave "Set as a pre-release" on. A desktop release must never take the
  place of the server's latest release. The workflow refuses one without it.
- Don't add, remove or replace a file. The workflow refuses that too.

You can still change the text after publishing.

### 6. Publishing

Before the first release, look once more at "immutable releases", for the
repository and for the organisation. Then press "Publish release".

This starts "Desktop publish". It needs no approval. It takes its scripts
from `main` and:

1. downloads the files and checks every update signature with the public key,
   and `latest.json` and `SHA256SUMS` against the files
2. refuses a lower version than the one in `desktop-stable`, and another
   public key
3. replaces `latest.json` in `desktop-stable`. The first time, it makes that
   release.
4. writes the text of `desktop-stable`, with the link to the new version

### 7. Looking whether it worked

- The run of "Desktop publish" is green, and its last step ends with
  `desktop-stable now has version 0.1.0`.
- The page of the release `desktop-stable` links to the new version.
- This prints the new version:

  ```bash
  curl -fsSL https://github.com/occupysaas/signxline/releases/download/desktop-stable/latest.json
  ```

- An older app that is installed finds the version with "Check for updates".
  On macOS and Windows, let it install the update. Do this for each release.
  It is the only test of the real update.

Apps check once a day by themselves, so not everybody sees it at once.

## Withdrawing a version

Nothing goes back. An app never installs a lower version, and the workflow
refuses one. So a bad version is withdrawn with a newer one:

1. Put the last good state on `main`, for example by reverting the change
   that was wrong.
2. Release it with a higher version, as above.
3. Write into the text of the bad release that it is withdrawn, and why.

Until the newer version is live, apps still offer the bad one.

Don't delete the bad release or its tag. Its `latest.json` can be needed when
[a file is missing](#latestjson-is-missing-in-desktop-stable).

## When a run stopped

A run is started again on its page: "Re-run jobs", and then "Re-run failed
jobs". Jobs with an environment have to be approved again. GitHub allows this
for 30 days.

### "Desktop release"

Nothing is public as a release before you publish the draft. So every run can
be started again, or dropped.

Each job has a time limit: two hours for `build-macos`, where Apple can take
long to notarise, and one hour for the others. If GitHub stopped a job at its
limit, start it again. If that was the job `draft`, first look for an
unfinished draft on the page of the releases, and delete it. If
`build-macos` needs more time again and again, raise `timeout-minutes` in
`desktop-release.yml` and in `apps/desktop/release/workflows.test.mjs` with a
pull request. The new limit holds for tags on commits that have it.

**Job `check`**

- **`the tag is "…", expected desktop-v…`:** the tag isn't the version in
  `Cargo.toml`. Delete the tag, and make the right one.
- **`The configuration isn't ready for a release`:** the reasons are in the
  log. `the public key is empty` means that the
  [public key](#filling-in-the-public-key) isn't filled in. Repair it with a
  pull request, then delete the tag and make it again on the new commit.
- **`The commit of this tag is not on main.`:** if you pushed the tag, delete
  it and make it again on `main`. If you didn't, find out who did.

**The builds and `sign-updates`**

- **`the secret … is missing or empty in this job's environment`:** add it to
  that environment, and start the job again.
- **`no signing provider is configured`:** see
  [Windows](#windows-the-environment-desktop-windows).
- **The job `build-macos` stops when it signs, or in a check after that:**
  look at the output of "Sign and package the app". The bundler only warns
  when it can't notarise, and the checks after it then fail. Look also
  whether Apple's developer site has a new agreement for you. Without it,
  Apple refuses to notarise.
- **`signed with another key`,** in "Check the signatures": the private key
  in the environment doesn't belong to the public key in the repository. Put
  the right one into the environment. Change the public key only if there was
  never a release.

**Job `draft`**

- **`There is already a release or a draft for desktop-v…`:** nothing was
  changed. If it is a draft that nobody needs, for example because an upload
  broke off, delete it on its page and start the job again. Don't delete the
  tag. If the release is published, it stays as it is, and you need a new
  version.
- **`the SHA-256 is …, expected …`** or **`… must not be in …`:** the files
  aren't those that the jobs before have made. Don't start this job again.
  Look at all jobs of the run, also whether one of them did something that it
  shouldn't. If you can't explain it, take it for an attack. Otherwise start
  all jobs again, so that everything is built new. The same message can come
  from `sign-updates`.
- **`the file is not what was signed`** and other messages of "Check the
  signatures": the same.
- **`the file has … bytes, and the app takes at most 300000000`:** installed
  apps would refuse the update. The app must get smaller. The comment at
  `MAX_BYTES` in `apps/desktop/release/manifest.mjs` says how the limit can
  be raised, which takes two releases.
- **A message of `gh` when it makes the draft:** look whether there is an
  unfinished draft on the page of the releases. Delete it, and start the job
  again.

### "Desktop publish"

The step "Check the release and let the apps find it" has one line for each
problem. Most of them start with the tag. The checks come first, and the run
changes nothing before all of them have passed.

It can be started again after every failure. **If `desktop-stable` isn't
published yet, look at "immutable releases" first,** for the repository and
the organisation. If it is on at that moment,
[installed apps can't be updated again](#2-immutable-releases-must-be-off), and
the run can't see it.

After 30 days, or if GitHub dropped the run, you can do the same from your own
computer, but only while no run of "Desktop publish" is running or waiting.
Otherwise both could change `latest.json` at once. You need `gh`, signed in as
somebody who may write to the repository, and the newest `main`:

```bash
git switch main
git pull --ff-only
cd apps/desktop
node release/publish.mjs desktop-v0.1.0
```

**A failure of GitHub or the network**

- **`gh …: …`:** start the run again. If it then says that `latest.json` is
  missing, go on [there](#latestjson-is-missing-in-desktop-stable). If
  GitHub refuses it the first time because of missing rights, a ruleset may
  keep the workflow from making the tag `desktop-stable`.
- **The run was cancelled before it began:** GitHub keeps only one waiting run
  when several releases are published quickly. Start it again, unless a
  higher version is live by now.

**Something is wrong with the new release**

- **`there is no published release with this tag`:** it was deleted, or made
  a draft again. If it should be live, publish it again. That starts a new
  run.
- **`GitHub doesn't say that this release can be changed. …`:** "immutable
  releases" was on when you published it. Switch it off for the repository
  and the organisation. This release stays as it is, so release a new
  version.
- **`the release is not a pre-release. …`:** edit the release, switch on "Set
  as a pre-release", and start the run again.
- **`… must not be in the release`:** somebody added a file. Remove it, and
  start the run again.
- **`… is missing in the release`,** or a message about a signature, the
  content of a file, `latest.json` or `SHA256SUMS`: somebody or something has
  changed the files since they were signed. Don't repair them by hand. Find
  out what happened. If you can't explain it, take it for an attack. Then
  release a new version.
- **`not a version after desktop-v`:** somebody has published a release with
  a tag like `desktop-v1`, which "Desktop release" would have refused. Delete
  this release and its tag.
- **`tauri.release.conf.json: …`** or
  **`the release configuration: not a public key: …`:** the public key on
  `main` is damaged. Put the right one back with a pull request, and start
  the run again.

**The new release doesn't follow the one that is live**

- **`version … is lower than … in desktop-stable`:** an older version can't
  go live. If you published it by mistake, write that into its text.
- **`desktop-stable already has version …, with another latest.json`:** one
  of the two files was changed after the version went live. Find out which
  one and by whom. Then release a new version, which replaces it.
- **`the public key is not the one in desktop-stable, …`:** installed apps
  would refuse every update. If the key on `main` was changed by mistake, put
  the old one back and release a new version. If somebody changed
  `update-key.pub`, put the [right one](#update-keypub-is-missing-in-desktop-stable)
  back. If you have a new key on purpose, see
  [below](#the-update-key-is-lost).
- **`latest.json in desktop-stable has no version`,** or a message that it
  can't be read: the file is damaged. Replace it as if it were missing.

**Something is wrong with `desktop-stable`**

- **`desktop-stable has no …`:** the next sections.
- **`the release desktop-stable is gone, but its git tag is there, …`:**
  [it was deleted](#desktop-stable-was-deleted).
- **`GitHub doesn't say that desktop-stable can be changed, …`:**
  [it is immutable](#desktop-stable-is-immutable).
- **`there are … releases with the tag desktop-stable. …`:**
  [there are too many](#there-are-two-releases-with-the-tag-desktop-stable).

**A run in a fork** says `this is …, but the app looks for updates in
occupysaas/signxline`. It does nothing there, and that is right.

### `latest.json` is missing in `desktop-stable`

An upload that broke off can cause this. Until the file is back, the check
for updates fails in installed apps. Nothing else happens to them.

1. Find out which version was live. The text of `desktop-stable` links to it,
   because the workflow changes the text last.
2. The same file is in the release of that version. Download it into an empty
   folder, and put it into `desktop-stable`. For 0.1.0:

   ```bash
   gh release download desktop-v0.1.0 --repo occupysaas/signxline \
     --pattern latest.json
   gh release upload desktop-stable latest.json --repo occupysaas/signxline \
     --clobber
   ```

   `--clobber` removes what a broken upload has left.
3. Start the run again that stopped. It replaces the file with the new one.

Don't write the file yourself, and don't take it from the release that should
go live now. The old file lets the run check the new version against it.

### `update-key.pub` is missing in `desktop-stable`

The file has the public key, as it is in `tauri.release.conf.json`. Take it
from the commit of the version that was live, not from `main` and not from a
message. For 0.1.0, in an empty folder of a clone:

```bash
git fetch origin tag desktop-v0.1.0
git show desktop-v0.1.0:apps/desktop/src-tauri/tauri.release.conf.json \
  > release.conf.json
node -p "require('./release.conf.json').plugins.updater.pubkey" \
  > update-key.pub
```

Compare it with one of your offline copies of `signxline-update.key.pub`.
Then put it back, and start the run again:

```bash
gh release upload desktop-stable update-key.pub --repo occupysaas/signxline \
  --clobber
```

Don't commit the two files.

### `desktop-stable` was deleted

Its git tag is still there, and the workflow sees from it that the release
was live. Don't delete the tag to get rid of the message. Then the workflow
would take the next release for the first one, and not notice a lower version
or another key.

1. Look at "immutable releases", for the repository and the organisation.
   **It must be off,** because `desktop-stable` will be published again.
2. Get `latest.json` and `update-key.pub` into one folder, with the commands
   of the two sections above. The text of `desktop-stable` is gone, so look
   for the last green run of "Desktop publish". Its log says which version it
   made live. GitHub deletes logs after some time. The list of the runs still
   shows the tags then. Otherwise take the highest version that was live.
3. Make a draft with the existing tag and the two files:

   ```bash
   gh release create desktop-stable --repo occupysaas/signxline \
     --draft --prerelease --title "signxline desktop" --notes "" \
     latest.json update-key.pub
   ```

4. Start the run again that stopped, or the last one, if none did. It writes
   the text and publishes the draft.

If the tag was deleted too, the workflow doesn't stop. It takes the next
release for the first one, without comparing the version and the key. So do
the first three steps before you publish anything else. With the two files in
the draft, the next run compares them again.

### `desktop-stable` was made a draft

Installed apps don't find it any more, as if it were deleted. Look at
"immutable releases" first, as above, because it will be published again.
Then start the last run of "Desktop publish" again. If both files are still
in the draft, it publishes it. If one is missing, the run says so.

### `desktop-stable` is immutable

Then it can't be repaired. GitHub doesn't take the setting back for a release
that was published with it. If you delete the release, GitHub doesn't give
the name of its tag to another one.

**Apps that are installed can then not be updated any more.** They keep
working, and go on seeing the last version that was live. They need a new app
with a new address, which people have to install by hand:

1. Switch "immutable releases" off, for the repository and the organisation.
2. Choose a new name in place of `desktop-stable`. It must not start with
   `desktop-v`, or the rules for those tags would hold for it too, and no
   release or tag may ever have had it. The name is in
   `apps/desktop/src-tauri/tauri.release.conf.json`,
   `apps/desktop/src-tauri/src/commands.rs`,
   `apps/desktop/release/check-config.mjs`,
   `apps/desktop/release/publish.mjs`, and in the tests that compare them.
   Change all of them in one pull request, and this guide too. The update key
   stays the same.
3. Release the new version.
4. Tell people that they have to download it once: in the README, in the text
   of the new release, and in the text of `desktop-stable`. GitHub still lets
   you edit the text of an immutable release, and the app's button for the
   download page leads there.

### There are two releases with the tag `desktop-stable`

Somebody has made another one by hand. Look at them on the page of the
releases. Keep the one that is published. If all of them are drafts, keep the
one with `latest.json` and `update-key.pub` of the version that was live, and
look at "immutable releases" before you go on, because it will be published.
Delete the others on their pages, not with `gh`, which can't tell them apart
by the tag. Don't delete the git tag. Then start the run again.

## Certificates

### A certificate has expired

The update key isn't affected, and it doesn't expire. Updates go on as soon
as there is a new certificate.

| | Still works | Doesn't work |
|---|---|---|
| Apple | Versions that are already signed and notarised: installing, starting, updating to one of them | Signing and notarising a new version |
| Windows | Versions that are already signed. Their signature has a timestamp, which shows that the certificate was valid then | Signing a new version |

1. Get a new certificate of the same type, best some weeks before the old one
   ends.
2. Replace the secrets in the environment. For Apple these are
   `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, and
   `APPLE_SIGNING_IDENTITY` if the name has changed.
3. Start the failed jobs again, or release the next version.

Notarising also needs the membership and the API key. If the membership has
ended, renew it. If the API key was revoked, make a new one and replace the
three `APPLE_API_…` secrets.

On Windows, look at the publisher's name after a change of the certificate.
If it is another one, say so in the text of the release.

### A certificate has leaked

Revoke it at Apple or at the provider, get a new one, and replace the secrets
in the environment. Ask them first what this means for versions that are
signed with it: macOS and Windows can refuse them after that. Then release a
new version soon. If the API key has leaked,
revoke it in App Store Connect.

## The update key is lost

It is lost when no copy of the key can be used any more, or nobody knows the
password. If both secrets are still in the environment `desktop-update-key`,
you can go on releasing with them. But GitHub doesn't give them back, so there
is no copy. Don't try to get them out through a workflow: whoever could read
the log or its files would have the key.

**Without the key, installed apps can never be updated again.** They refuse
everything that another key has signed. They keep working, but they don't get
security fixes. There is no way around this, and that is what the key is for.

1. [Make a new key](#the-update-key). Keep it better than the last one.
2. Choose a new address, as for an
   [immutable `desktop-stable`](#desktop-stable-is-immutable). At the old
   one, installed apps would be offered updates that they have to refuse. The
   workflow also refuses another key there.
3. Change the public key and the address in one pull request, replace the two
   secrets, and release the new version.
4. Tell people that they have to download it once by hand. Write it into the
   text of `desktop-stable`, which is the download page of the old apps.

## The update key has leaked

Somebody else has the key and the password, or may have them. They can sign a
file that installed apps accept as an update. But the key alone isn't enough:
the apps only look at the releases of this repository, over HTTPS. So the
other one must also be able to change those.

1. **Close the way to the releases at once.** Look who may write to the
   repository, and remove everybody who doesn't need it. Change your
   passwords, and revoke tokens that you don't know. Approve no run.
2. Look whether the key was used. Compare `latest.json` in `desktop-stable`
   with the one in the release that it names, and look for releases, tags and
   runs that you don't know. If installed apps were offered something that
   isn't yours, tell people at once.
3. Delete the two secrets in `desktop-update-key`.
4. Go on as if the key were [lost](#the-update-key-is-lost): a new key, a new
   address, and a new app that people install by hand. Tell them why.

The key can't be revoked. Apps that know it trust it until they are replaced.
So the old `desktop-stable` must stay under your control, also when nothing
new comes there.

A last update that is signed with the old key could bring the new key to
installed apps. The workflows don't support that, because they refuse a
changed key. It would need a design and a review of its own, and apps that
miss that update would still need the download by hand.

## What the automatic checks don't show

- **Real certificates.** The first release is the first time that the steps
  for signing and notarising run. Expect to repair something, and don't
  announce a date before.
- **GitHub itself.** `publish.mjs` is tested with a pretend GitHub in memory.
  It has never changed a real release.
- **The settings.** No check reads the environments, their reviewers and tag
  rules, the ruleset, or the setting "immutable releases".
- **Attacks by somebody who can push a tag.** The checks in the workflow come
  from the tagged commit. They find mistakes. Your look before each approval
  is what protects the secrets.
- **Bad code inside a build.** The hashes between the jobs show when another
  job has changed a file. They don't show what a package or a tool did in the
  job that made it.
- **The update of the released files.** The update test uses builds of its
  own, with another key and without HTTPS. Unit tests check the HTTPS rule,
  but not for a redirect to an address without it. On macOS, the test builds
  for the processor of its own computer only.
- **Other systems than those of CI.** The app is started on Ubuntu 22.04, and
  on the macOS and Windows versions that GitHub has at that time. Nobody has
  started it on Debian, on the oldest macOS that it should support, on Windows
  10, or on both processors of a Mac, unless you did.
- **How it looks and feels.** The tests read the page without a screen. Look
  at both themes, large text, the keyboard and a screen reader yourself.
- **Every licence notice.** The scripts find the texts of all packages. A
  notice without a copyright line, in the middle of some code, can still be
  overlooked.
- **The text of the release,** and whether the version is a good one.
