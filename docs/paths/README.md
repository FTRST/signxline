# Parallel work paths

Several people work on signxline at once. This page splits the rest of the
[roadmap](../superpowers/specs/2026-11-06-signxline-roadmap-design.md) into
items you can claim, so two people never build the same thing or start
something before what it needs has merged. The items are the plans of
sub-projects 1 to 4 in the
[breakdown](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md).

Each item has a one-page brief in this folder and an open GitHub issue
labelled `path`. The design behind these rules is
[2026-11-15-signxline-parallel-paths-design.md](../superpowers/specs/2026-11-15-signxline-parallel-paths-design.md).

## Free today

One item is free to claim:

- **Plan 1.2, OAuth and accounts.** It needs only Plan 1.1, which has
  merged.

Plans 1.1, 1.4a and 4.1 have merged. Every other item still needs Plan 1.2
or something after it.

Plan 1.1 (foundation) merged on 2026-12-14, so Plan 1.2 is free; then 1.3;
then 1.4b and 1.7 together; then 1.5.
Once sub-project 1 is done, Plans 2.1, 2.2, 2.5 and all of 3.1 to 3.6 open
together.

This section is a snapshot from 2026-12-14. The live status is always the
issue list:

```bash
gh issue list -R occupysaas/signxline --label path --state open --limit 50
```

## Tracks

Every item belongs to a track. A track fixes the order of its items and the
part of the code they touch. Only one item per track is in progress at a
time, except for items marked *independent*.

| Track | Items, in order | Code area |
|---|---|---|
| F — Foundation | 1.1 | `signxline-core`, `signxline-store`, `apps/signxline` |
| A — API | 1.2 → 1.3 → 1.7 | `signxline-oauth`, `signxline-api`, `signxline-connect`, `signxline-convert`, `api/` |
| P — PDF | 1.4a → 1.4b → 1.6 | `signxline-pdf`, the render worker, completion and sealing |
| U — Signing UI | 1.5 | `apps/signing-ui`, email |
| R — Release | 1.8 | conformance harnesses, release build |
| T — Templates and console (each item independent) | 2.1; 2.2; 2.3; 2.4; 2.5; 2.6 | templates API, `signxline-templates`, the console app, reflowed signing, workflow jobs |
| I — Accounts and identity (each item independent) | 3.1; 3.2; 3.3; 3.4; 3.5; 3.6 | identity, permissions, brands, SMS, settings, hosted operations |
| D — Desktop | 4.1 → 4.2 → 4.3 → 4.5 → 4.6; 4.4 (independent) | the Tauri app; 4.4 is template content |

In the table below, "SP1" means all of sub-project 1, that is, Plan 1.8 has
merged.

| Item | Track | Needs | Brief | Issue |
|---|---|---|---|---|
| 1.1 Foundation | F | 1.0 (merged) | [brief](plan-1.1-foundation.md) | [#2](https://github.com/occupysaas/signxline/issues/2) |
| 1.2 OAuth and accounts | A | 1.1 | [brief](plan-1.2-oauth-accounts.md) | [#3](https://github.com/occupysaas/signxline/issues/3) |
| 1.3 Contract and envelopes | A | 1.1, 1.2 | [brief](plan-1.3-contract-envelopes.md) | [#4](https://github.com/occupysaas/signxline/issues/4) |
| 1.4a PDF engine library | P | 1.0 (merged) | [brief](plan-1.4a-pdf-library.md) | [#5](https://github.com/occupysaas/signxline/issues/5) |
| 1.4b PDF engine in the server | P | 1.3, 1.4a | [brief](plan-1.4b-pdf-server.md) | [#6](https://github.com/occupysaas/signxline/issues/6) |
| 1.5 Signing experience | U | 1.3, 1.4b | [brief](plan-1.5-signing-experience.md) | [#7](https://github.com/occupysaas/signxline/issues/7) |
| 1.6 Completion and evidence | P | 1.4b, 1.5 | [brief](plan-1.6-completion-evidence.md) | [#8](https://github.com/occupysaas/signxline/issues/8) |
| 1.7 Connect and conversion | A | 1.3 | [brief](plan-1.7-connect-conversion.md) | [#9](https://github.com/occupysaas/signxline/issues/9) |
| 1.8 Conformance and release | R | 1.1, 1.2, 1.3, 1.4a, 1.4b, 1.5, 1.6, 1.7 | [brief](plan-1.8-conformance-release.md) | [#10](https://github.com/occupysaas/signxline/issues/10) |
| 2.1 Templates API | T (independent) | SP1 | [brief](plan-2.1-templates-api.md) | [#11](https://github.com/occupysaas/signxline/issues/11) |
| 2.2 Template format | T (independent) | SP1 | [brief](plan-2.2-template-format.md) | [#12](https://github.com/occupysaas/signxline/issues/12) |
| 2.3 Sending console | T (independent) | SP1, 2.2 | [brief](plan-2.3-sending-console.md) | [#13](https://github.com/occupysaas/signxline/issues/13) |
| 2.4 Responsive signing | T (independent) | SP1, 2.2 | [brief](plan-2.4-responsive-signing.md) | [#14](https://github.com/occupysaas/signxline/issues/14) |
| 2.5 Workflow features | T (independent) | SP1 | [brief](plan-2.5-workflow-features.md) | [#15](https://github.com/occupysaas/signxline/issues/15) |
| 2.6 Conformance (sub-project 2) | T (independent) | 2.1, 2.2, 2.3, 2.4, 2.5 | [brief](plan-2.6-conformance.md) | [#16](https://github.com/occupysaas/signxline/issues/16) |
| 3.1 Bring-your-own OIDC | I (independent) | SP1 | [brief](plan-3.1-byo-oidc.md) | [#17](https://github.com/occupysaas/signxline/issues/17) |
| 3.2 Users and permissions | I (independent) | SP1 | [brief](plan-3.2-users-permissions.md) | [#18](https://github.com/occupysaas/signxline/issues/18) |
| 3.3 Brands and signing groups | I (independent) | SP1 | [brief](plan-3.3-brands-signing-groups.md) | [#19](https://github.com/occupysaas/signxline/issues/19) |
| 3.4 SMS and phone | I (independent) | SP1 | [brief](plan-3.4-sms-phone.md) | [#20](https://github.com/occupysaas/signxline/issues/20) |
| 3.5 Account settings | I (independent) | SP1 | [brief](plan-3.5-account-settings.md) | [#21](https://github.com/occupysaas/signxline/issues/21) |
| 3.6 Hosted operations | I (independent) | SP1 | [brief](plan-3.6-hosted-operations.md) | [#22](https://github.com/occupysaas/signxline/issues/22) |
| 4.1 Desktop shell and packaging | D | nothing | [brief](plan-4.1-desktop-shell.md) | [#23](https://github.com/occupysaas/signxline/issues/23) |
| 4.2 Offline fill and sign | D | 4.1, 1.4a, 1.6 | [brief](plan-4.2-offline-fill-sign.md) | [#24](https://github.com/occupysaas/signxline/issues/24) |
| 4.3 Template editor | D | 4.1, 2.2 | [brief](plan-4.3-template-editor.md) | [#25](https://github.com/occupysaas/signxline/issues/25) |
| 4.4 Starter library | D (independent) | 2.2 | [brief](plan-4.4-starter-library.md) | [#26](https://github.com/occupysaas/signxline/issues/26) |
| 4.5 Import | D | 4.3 | [brief](plan-4.5-import.md) | [#27](https://github.com/occupysaas/signxline/issues/27) |
| 4.6 Server connection | D | 4.1, SP1 | [brief](plan-4.6-server-connection.md) | [#28](https://github.com/occupysaas/signxline/issues/28) |

Plan 1.0 (spikes) has merged, so a dependency on it is already met.

For sub-project 1, [design-owners.md](design-owners.md) says which plan builds
each part of the design.

## Claiming

- **Claim:** comment `claiming` on the item's issue. Only the maintainer
  (`thomasmeadows`) can add labels today, so the maintainer confirms your
  claim by adding `claimed` and assigning you.
- **A claim request blocks like a claim.** An open issue with a comment
  starting with `claiming`, from someone other than the maintainer, and no
  `claimed` label is **claim requested**. It counts as taken, for that item
  and for its track, until the maintainer confirms it or declines it, or
  until it lapses. This stops two people claiming the same thing before
  anyone has looked. If two people comment `claiming`, the first comment
  wins.
- **An unconfirmed claim request lapses after 7 days.** If the maintainer
  hasn't answered it by then, it no longer blocks anything and the item is
  free again. Anyone can comment `claiming` again, including the person
  whose request lapsed.
- **Wait for the confirmation.** Don't start work on an item before the
  maintainer has confirmed your claim.
- **Only the latest claim comment counts.** The three keywords are matched
  at the start of a comment, in any case. A later comment starting with
  `released` (from the claimant or the maintainer) or `declined` (from the
  maintainer) cancels every earlier `claiming` comment, and the item is free
  again unless it still has the `claimed` label.
- **The label outranks comments.** An issue with `claimed` is claimed by its
  assignee, whatever the comments say.
- **Release:** comment `released`. The maintainer also removes `claimed` and
  the assignee. When a claim goes quiet, the maintainer asks first, then
  comments `released` and removes the label.
- **Shared files:** when two pull requests change the same shared files,
  the one that merges later rebases.
- **Maintainer-only items** can't be claimed by contributors. A `claiming`
  comment on one is ignored. No item carries `maintainer-only` today.
- **Finish:** the pull request that completes the item says
  `Closes #<issue>`, so merging it closes the issue.

## Free items

An item is **free** when all of these hold:

- its issue is open, not `claimed` and not claim requested
- every item it needs has merged (its issue is closed)
- no other item in its track is claimed or claim requested
- it is not `maintainer-only`, unless the maintainer is the one asking

Independent items (every track T item, every track I item and Plan 4.4)
ignore the track rule, and they don't count toward it. A claimed Plan 4.4
does not block 4.2 or 4.3.

## Decision IDs

`docs/compat/decisions.md` numbers decisions in one sequence, so two
branches would otherwise both take the next number. Each item owns a block
named after its plan number: Plan N.M owns D-0NM0 to D-0NM9.

- Plan 1.2 owns D-0120 to D-0129, Plan 2.3 owns D-0230 to D-0239, and so on.
- Plan 1.4's block is shared: 1.4a has D-0140 to D-0144, 1.4b has D-0145 to
  D-0149.
- The IDs the sub-project 1 design reserved stay where they are: D-0003
  belongs to Plan 1.4b, and D-0004 to D-0006 to Plan 1.3.

Blocks carry no ordering, so reserving them is safe. If you run out, ask the
maintainer for another block.

## Migrations

Several plans add database migrations, under
`crates/signxline-store/migrations/sqlite/` and
`crates/signxline-store/migrations/postgres/`. The store applies only
migrations numbered above the highest one a database has recorded, so a
lower number merged later would be skipped.

A new migration takes its number when its branch merges: the next one after
the latest on `main`, the same number in both folders. Never reserve
numbers. The `migrations` check (`.github/workflows/migrations.yml`) catches
a pull request whose new migration is numbered at or below `main`'s latest.
It also runs on every push to `main`, in case a pull request went stale
after its last check. See
[CONTRIBUTING.md](../../CONTRIBUTING.md#migration-numbers).

## Session protocol

Agent sessions follow [AGENTS.md](../../AGENTS.md):

1. Unless you name a task, the agent lists the items with their status
   (free, claimed, claim requested, blocked or maintainer-only) and asks
   which one to work on.
2. On the item you choose, it claims the item, reads the brief, then runs
   brainstorming → spec → plan → implementation.
3. When the pull request merges or work stops, it updates the issue and asks
   what is next.

## Later

Sub-project 5, the long tail, has no items yet. It is chosen from what users
ask for: the remaining eSignature areas (for example PowerForms, chunked
uploads, folders, document generation, payments, cloud storage), LTV (PAdES
B-LT/B-LTA), and possibly the Click, Rooms or WebForms APIs
([roadmap §7.5](../superpowers/specs/2026-11-06-signxline-roadmap-design.md#75-sub-project-5-long-tail)).
An area becomes an item, with a brief and an issue, when the maintainer
picks it.
