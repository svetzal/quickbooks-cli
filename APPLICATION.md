# Application status

This page says what has been checked against live services, what has only been
checked by local tests, and which statements the owner has made to Intuit. Git
history has the earlier records.

## The app

Mojility Connect is one Intuit app. Mojility uses it for its own QuickBooks
companies and for the companies of clients that approve it. The
[charter](CHARTER.md) gives the scope. The app asks Intuit for the accounting scope,
which always includes write access. Read-only is a rule of this CLI and not of
Intuit's approval.

The app was created on 2026-12-22 and is in development. It has development keys
for sandbox companies only. It has no production keys, because nobody has filled
in Intuit's app questionnaire for it. The answers must describe an app that client
companies connect to.

An earlier Intuit app, gilt, served the single-company release. Its questionnaire,
approval and production credentials belong to that app and do not carry over.

## Owner declarations

- The owner approved the privacy policy and the terms for internal use on
  2026-10-19. The text in `infra/qbo-auth-broker/lambda/pages.json` has since
  changed to cover client use. The owner must approve it before it is deployed.
- The owner confirmed on 2026-10-19 that ChatGPT model training and Codex
  environment training are disabled. The new privacy text also covers Anthropic,
  and the owner has not confirmed that setting yet.

Nothing here certifies MFA enforcement by Intuit, external scans or wider
organizational controls.

## Checked live, with an earlier release

The single-company release, with the gilt app and broker contract v2, passed connection, token
refresh, revocation, reconnection and a customer lookup with a sandbox company. It
also passed connection, refresh and a customer lookup with Mojility's production
company. HTTPS, the public pages and their security headers passed on the
deployed broker.

A live check showed that `SELECT * FROM Preferences` works and that
`GET preferences/ID` does not. It also showed that the ID in `CompanyInfo` is not
the company ID that a request uses.

## Not checked live yet

Local tests cover all of these. None has run against Intuit or a deployed broker:

- broker contract v3, the operator key, invitations and several companies
- the new record kinds, `query`, reports and export
- creating and sending estimates and invoices, which need a sandbox company, an
  owner's grant and an owner who has read the proposal

Three assumptions need a check in a sandbox company before anyone relies on them:

- Pages are read with `ORDERBY Id`. Intuit's reference does not list `Id` as
  sortable. The CLI fails if an ID comes twice, and compares the total with
  QuickBooks' count.
- `SELECT COUNT(*)` with the same filter is expected to work for every kind.
- `tax-summary` may not exist for Canadian companies.

## Contracts

| Boundary | Contract | Verified by |
| --- | --- | --- |
| CLI and broker | [qbo-broker-v3](contracts/broker-v3.json) | Rust consumer tests and Python provider tests, in the same gates |
| CLI and Intuit, for sales documents | [qbo-sales-v1](contracts/qbo-sales-v1.json), minor version 75 | Consumer tests only, because Intuit is an external vendor |
| CLI and secret store | [credential-store-v2](contracts/credential-store-v2.rs) | Tests on Linux, and a replay against an earlier release |

CI prints the hash of each contract and the commit that it tested.
