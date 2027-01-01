# The operator's page (#150)

Follow-up to Plan 3.6, §11. Status: built.

## Purpose

The operator of a server limits accounts, suspends them and reads their use on the command
line. This page does the same in the console, for people who don't work on the server itself.

## Who may open it

| Way | |
|---|---|
| **A. A user that the command line names (chosen)** | `signxline operator add --user …`. The normal login, with its second factor or the login provider. Removing somebody works at once, and each change names the person who made it. |
| B. A list of users in the configuration | The same, but each change needs a restart of every process. |
| C. A page on the metrics port with a token of its own | No login, but a shared secret, no names in the log, and plain HTTP. |

- Nothing in the API or the console makes an operator. An account's admin, also of the
  operator's own account, can't.
- Who signs in with a password needs a second factor (TOTP). `operator add` refuses a user
  without one, and each request asks again, so the page closes when it is turned off. Who signs in
  at a provider only has that provider's second factor.
- An operator needs no membership, and the role gives no rights in any account: no envelopes,
  no members, no keys.
- A visit opened by another application never has it.

## What it does

- **List:** all accounts by name, 50 on a page, with this month's envelopes, users and
  suspension. Search by a part of the name or the whole ID, or only the suspended ones.
- **Account:** use (as `signxline account usage`), limits with the server's defaults, and the
  suspension with its reason.
- **Limits:** only the fields that the person changed are sent, so two operators don't undo
  each other's work.
- **Suspend, change, lift:** the same levels as the command. A reason is needed.

The command line and the page share their code (`hosting.rs`). Both write the account's audit
log: `account.suspend`, `account.resume` and, new, `account.quota` with the old and new values. The
page's entries name the user. What is done is in `console_access` too, reading included, and so is
everything that was denied. A mistyped limit isn't.

## Requests

Under `/console/api/operator/accounts`, with the console's login, `X-Console-Scope`, and for changes the
same proof of origin as all others (Origin, CSRF token).

| | |
|---|---|
| `GET ?search=&suspended=&offset=` | `accounts`, `total` |
| `GET /{id}` | one account; each change answers with the same |
| `PUT /{id}/limits` | `{"users": 5, "storage_mib": "unlimited", "envelopes_per_month": "default"}` |
| `PUT /{id}/suspension` | `{"level": "sending" \| "all", "reason": "…"}` |
| `DELETE /{id}/suspension` | |

A change locks the person's own account (shared) and the other one (for a change) in the order of their
IDs, as a switch of accounts does, so two operators can't block each other.

## Not in it

Making accounts and users, operator rights for single accounts, and charts. The command line
and the metrics have the rest.
