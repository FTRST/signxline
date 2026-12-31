# Releasing the server

For the maintainer. A push to the branch `release` starts
[`release.yml`](../.github/workflows/release.yml), which tests everything, builds
it, waits for an approval and publishes. Nothing is published from `main`. The
desktop app has [releases of its own](desktop-release.md).

Before approval, the release images must pass full conformance and production
checks on amd64 and Node signing scenario 1 on arm64.

## Set up once

1. **The environment `production`** (Settings, Environments), with a required
   reviewer, and with only the branches `release` and `release-*` allowed. GitHub
   makes a missing environment by itself, without any protection, and then
   nobody is asked. The workflow doesn't check this.
2. **The branch `release`.** The first push below makes it. Protect it, and
   `release-*`, with a ruleset: only the maintainer may push, and nobody may
   force a push or delete it.
3. **Tags.** If a ruleset protects tags that begin with `v`, GitHub Actions must
   be allowed to make them.
4. **After the first release: the package.** GitHub makes a new package private.
   Open it under the organisation's Packages, then Package settings: set its
   visibility to public, and check that the repository is linked. Without this
   nobody else can fetch the image.

## Make a release

1. On a branch from `main`, set the version, for example `0.1.0-rc.1`:
   - in `Cargo.toml`, under `[workspace.package]`;
   - in the lock files, with these commands:

     ```bash
     cargo update --workspace
     for crate in api pdf templates; do
       cargo update --manifest-path crates/signxline-$crate/fuzz/Cargo.toml \
         -p signxline-$crate
     done
     cargo metadata --manifest-path apps/desktop/src-tauri/Cargo.toml >/dev/null
     ```

     They must change nothing but the versions of signxline's own crates.
   - in `CHANGELOG.md`: put a heading `## [0.1.0-rc.1]` below `## [Unreleased]`, so
     that the text belongs to the version. Its text becomes the notes of the
     release. Check that it says what works and what doesn't.
2. Run `scripts/check-release.sh`. It must print the version. The check
   `release-check` does the same on the pull request.
3. Merge it into `main`, and wait until its checks pass.
4. Look at the environment `production` in the settings: its required reviewer and
   its two branch rules must still be there. Do this before each release.
5. Move `release` to that commit:

   ```bash
   git fetch origin
   git push origin origin/main:release
   ```

6. Open the run under Actions, "Release". Its summary shows the version, the notes
   and whether the commit is on `main`. When all tests have passed it waits:
   choose "Review deployments" and approve `production`, or reject it. Until then
   nothing was published.
7. Look at the release and try the commands in its notes.

A version with a hyphen, such as `0.1.0-rc.1`, is a pre-release. It never becomes
the "latest" release, and its image gets no tag but the version. Any other version
also gets the image tag `<major>.<minor>`, unless a higher patch of it is tagged,
and `latest`, on GitHub too, unless any higher version is tagged. So these never
go back, also when an old run is repeated (`scripts/release-tags.sh`).

The image first gets only its version tag. After the Git tag and GitHub
release exist, `promote-image` reads the published Git tags again and points
eligible names at the same multi-platform digest. It skips pre-releases.

If several runs are approved, they publish one after the other. Approve only the
newest run of a version, and reject the others: once one is published, another
commit with the same version is refused.

**A dry run.** Push a commit whose `CHANGELOG.md` has only "Unreleased", or whose
version has a tag already. Everything is tested and built, and nothing published.

**A patch of an older version.** Branch `release-0.1` from the tag `v0.1.0`, put the
fixes and the new version on it, and push it. It gets `0.1` as an image tag, but
not `latest` if a higher version is out. (Git can't have a branch `release/0.1`
beside `release`.)

## Before 1.0

A release doesn't wait for a trademark search (maintainer, 2026-12-25). Before
1.0 these must be done:

- the review of the wording of the disclosure and the certificate (roadmap §9.1);
- the sealed sample file opened in Adobe Reader;
- the checks that other plans own, green on that commit: the PDF corpus of at
  least 200 files, fuzzing, the signing page's size, speed and accessibility, and
  the validators of sealed files;
- someone new gets from a clone to green tests with README and CONTRIBUTING
  alone.

## If something fails

- **Before the approval:** nothing was published. Fix it on `main` and move
  `release` again. If only GitHub had a problem, choose "Re-run failed jobs".
- **`publish-image`:** choose "Re-run failed jobs". It pushes the same tested files.
- **`publish-release`:** the versioned image is public already. The floating
  names are unchanged. Choose "Re-run failed jobs". If the release is there
  after all, the job compares its files and goes on.
  - If GitHub refuses to make the tag ("Resource not accessible by
    integration"), the workflow files of that commit may differ from those on
    `main`, which the workflow's own token may not tag. Make the tag by hand,
    then re-run the failed job, which checks that it is on the right commit:

    ```bash
    git tag v0.1.0-rc.1 <commit>
    git push origin v0.1.0-rc.1
    ```

- **`promote-image`** can be re-run alone, even after a newer release.
  It needs neither the build artifacts nor another release. When the run is too
  old for that, do it by hand, with the digest that the release's run shows:

  ```bash
  docker login ghcr.io
  scripts/release-tags.sh 1.2.3 <commit> ghcr.io/occupysaas/signxline@sha256:<digest>
  ```

- **A bad release:** don't replace it or move its tag. Say so in its notes, and
  release a new version.
- GitHub lets a run be repeated for 30 days, and keeps its files for as long as the
  repository's settings say. After that, push again instead.

## What is published

| What | Where |
|---|---|
| `signxline-<version>-linux-{amd64,arm64}.tar.gz` | the release: the program, `LICENSE`, `NOTICE`, `CHANGELOG.md`, and the licences of the packages in it |
| `SHA256SUMS` | the release |
| `ghcr.io/occupysaas/signxline:<version>` | one name for both platforms, each with its provenance and its list of contents (SBOM). The licences are in `/usr/share/doc/signxline` |
| Attestations | for the archives and the image; `gh attestation verify` checks them |

The image is the file that was tested. It is Debian with signxline added, so it
also holds Debian's own programs, some of them under the GPL. They run beside
signxline and aren't linked to it; their licences are in `/usr/share/doc`. So is that
of Mozilla's list of certificate authorities, which the image has too.

## Reading image test failures

A timeout on the outbound probe leaves isolation unproven. Check the listener
and network before repeating the test. For the hostile PDF, the test accepts a
CPU or wall-clock limit or a worker allocation failure. The latter is consistent
with the address-space limit but does not prove what exhausted memory. A stack
overflow or an abort without a recognized diagnostic fails the check.
