# Sending console checks

## Outcomes

Local runs of 2026-12-28 on one Linux machine, on commit `daea02a` with the
conformance scenarios added. WebKit doesn't start there: it runs on GitHub
Actions, with the full suites.

| Check | Outcome |
| --- | --- |
| Harness, unit tests | 215 passed, 0 failed, 0 skipped |
| Console contract on SQLite and PostgreSQL, including edit and correct | 98 passed, 0 failed, 0 skipped (on `35a6ee6`, before the last changes to the page) |
| Page, unit tests | 177 passed, 0 failed, 0 skipped |
| Chromium and Firefox: accessibility, frames and returns | 54 passed, 0 failed |
| Chromium and Firefox: send, sign and collect, by mouse, touch and keyboard | 9 passed (on `35a6ee6`; the one by keyboard in Firefox after a repair of the test) |
| WebKit (Playwright's build for Linux) | runs on GitHub Actions. It keeps no cookie for a site in a frame of another, so the frame tests check the page that explains this, and the other tests open the view by itself. |
| Browser performance budget | passed |

| Unchanged example | Node | Python | Java | C# |
| --- | --- | --- | --- | --- |
| eg011 Prepare | passed | passed | passed | passed |
| eg011 Tagger | passed | passed | passed | passed |
| eg012 list | passed | passed | passed | passed |
| eg012 draft | passed | passed | passed | passed |
| eg012 sent | passed | passed | passed | passed |

Scenario 22 checks converted pages, resolved anchors, restricted edits and
the draft's REST status. The issuer supplies a bare ticket. C# replaces
`send=1` with `send=0` for recipient entry when present. The harness also
tries the resulting hint on a bare ticket. Scenario 23 checks account
access, the starting screen, target and REST status. Edit and correct
belong to signxline's `view_contract` cases only.

### Commands

```sh
node --test 'tests/conformance/lib/*.test.mjs'
node tests/conformance/run.mjs prepare
node tests/conformance/run.mjs run --scenario 22
node tests/conformance/run.mjs run --scenario 23
cargo test -p signxline-api --test console   # with SIGNXLINE_TEST_PG_URL
```

The browser tests and the budget are in
[console.yml](../../.github/workflows/console.yml).

## Manual observations

| Check | Revision | Device, browser and assistive technology | Observation |
| --- | --- | --- | --- |
| Screen reader announcements and reading order | | | not run yet |
| Keyboard focus through review and return | | | not run yet |
| Contrast and focus indicators | | | not run yet |
| Touch with the on-screen keyboard open | | | not run yet |
| Browser zoom at 400% | | | not run yet |
