# A login provider for each account (#148)

## Goal

On a server with several customers, people of an account sign in with the OpenID Connect
provider of their own organisation.

## Threats

The customer runs the provider and can make it say anything. So:

| Threat | Answer |
|---|---|
| It claims somebody else's address | It counts only for stored addresses in its domains, at every sign-in. The operator enters the domains. |
| It gets a code of another provider | Own callback address and client; the attempt stores which provider was asked. |
| Its metadata points into the server's network | The same address check as for webhooks, before each request and at name lookup. |
| It signs in as an operator | `operator add` and the operator's page refuse addresses in its domains. |
| Somebody finds out who has a user | The lookup by address uses the domain alone. |

## Parts

- **Store:** `account_provider` and `provider_domain` (one provider for a domain),
  `oidc_attempt.account_id`. Migration 0041; older servers must be stopped, because they
  would accept passwords where the provider is required.
- **Sign-in:** "Sign in with your organisation" asks for the address and shows a link to the
  provider. It is a link because the pages' policy forbids a form to lead elsewhere.
- **Command line:** `account login-provider set|show|remove` and `--account` for
  `user identity link|unlink|allow`. The secret is sealed with the master key.
- **Required:** refuses passwords, the server's provider and open sign-up for the domains.

## Not in it

Account admins can't set a provider themselves. That needs a proof that a domain is theirs,
for example a DNS record. SAML isn't supported.
