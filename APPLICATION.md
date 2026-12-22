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

The app was created on 2026-12-22. The owner submitted Intuit's app questionnaire
that day and Intuit approved it, so the app has production keys. The broker holds
them in AWS Secrets Manager and uses them for production requests. The first
production company is Mojility's own. The questionnaire describes an app that client
companies connect to.

An earlier Intuit app, gilt, served the single-company release and was deleted on
2026-12-22. Its approval and production credentials did not carry over.

## Owner declarations

- The owner approved the privacy policy and the terms for internal use on
  2026-10-19, and the text that covers client use on 2026-12-22. That text is
  deployed.
- The owner decided on 2026-12-22 that customers' records do not go to AI
  providers. The CLI writes a production company's records to local files and never
  prints them. The owner approved privacy text that says so on the same day, and it
  is deployed.
- The owner confirmed on 2026-10-19 that ChatGPT model training and Codex
  environment training are disabled.

Nothing here certifies MFA enforcement by Intuit, external scans or wider
organizational controls.

## Checked live

On 2026-12-22, with Mojility Connect, broker contract v3 and a Canadian sandbox
company:

- The public pages answer. A session request without an operator key gets HTTP 403.
- `company connect` works, and so does an invitation from its page to collection.
  Collecting early reports that it is pending. A used link gets HTTP 410.
- `export` read all 28 kinds, and each count matched `SELECT COUNT(*)`. Some kinds
  had no records.
- `ORDERBY Id` is accepted. Smaller pages of customers, accounts, invoices and
  purchases gave the same records in the same order as one large page. The order
  is not strictly by number.
- All sixteen reports run, including `tax-summary` for the Canada Revenue Agency.
- Two commands that ran together after the access token expired made one refresh
  call to the broker. The second command waited and used the new token.
- `records list`, `report run` and `query` write a new private file with
  `--output`, and refuse a file that exists.
- A refused query shows QuickBooks' fault and `intuit_tid`.

On the same day, with the production keys and Mojility's own company:

- An invitation worked from its page to collection.
- `export` read the 26 default kinds. Each count matched QuickBooks and no ID came
  twice. Two kinds had more than 1000 records, so reading several pages is proven.
  A sandbox company was read at the same time.
- `records show company-info --output` wrote a private file.
- `records list`, `records show` and `report run` without `--output` were refused,
  and so were `document execute` and a file in a Git working tree.

An earlier release, with the gilt app, showed that `SELECT * FROM Preferences`
works and that `GET preferences/ID` does not. It also showed that the ID in
`CompanyInfo` is not the company ID that a request uses.

## Not checked live yet

Local tests cover these:

- revocation through broker contract v3
- creating and sending estimates and invoices, which need a sandbox company, an
  owner's grant and an owner who has read the proposal

## Contracts

| Boundary | Contract | Verified by |
| --- | --- | --- |
| CLI and broker | [qbo-broker-v3](contracts/broker-v3.json) | Rust consumer tests and Python provider tests, in the same gates |
| CLI and Intuit, for sales documents | [qbo-sales-v1](contracts/qbo-sales-v1.json), minor version 75 | Consumer tests only, because Intuit is an external vendor |
| CLI and secret store | [credential-store-v2](contracts/credential-store-v2.rs) | Tests on Linux, and a replay against an earlier release |

CI prints the hash of each contract and the commit that it tested.
