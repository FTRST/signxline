# Starter library Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** Eight original contract templates in the `.sxl.json` format, tested and indexed.

**Architecture:** Plain files in `templates/`. One test in `signxline-templates` goes through the folder, so a new file is checked without new code.

**Tech Stack:** the format of Plan 2.2, its `parse`, `fill` and `render`; veraPDF in the validators.

**Spec:** [design](../specs/2026-12-30-signxline-plan-4.4-starter-library-design.md)

## Global Constraints

- All of spec §4, for every file. No outside template is opened or copied.
- No new dependency. One pull request, `Closes #26`. Decisions D-0440 and D-0441.

## Review Focus

- A long company name in the signature block: no error, nothing overlaps.
- A blank left empty: refused by `fill`, named by its label.
- A4 instead of Letter: the block still stays together.
- An optional blank without a value: the sentence still reads right.
- The same blank used twice shows the same value.

### Task 1: The test of the folder

**Files:** `crates/signxline-templates/tests/library.rs`, `crates/signxline-templates/tests/files/library/`

- [x] `every_template_is_canonical`, `every_notice_says_it`, `every_blank_and_role_is_used`,
  `every_role_signs_in_one_block`, `each_renders_on_both_sizes`, `long_names_fit`,
  `an_empty_blank_is_named`, `the_index_is_complete`. They fail while `templates/` is empty.

### Task 2: The texts

**Files:** the eight files of spec §3, their values, `templates/README.md`

- [x] Write each, then its values; the tests of task 1 pass
- [x] Read every rendered page

### Task 3: Validators and documents

**Files:** `tests/validators/templates.sh`, `docs/template-format/README.md`, `docs/compat/decisions.md`,
`README.md`, `CHANGELOG.md`, `docs/paths/README.md`

- [x] veraPDF for each on both sizes
- [x] D-0440, D-0441; the index says that no lawyer has reviewed the texts
- [x] Review by someone who didn't write them, one round of fixes
