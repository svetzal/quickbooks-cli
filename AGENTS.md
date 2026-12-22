# QuickBooks CLI guidance

Read CHARTER.md first. Work directly on main. Do not create pull requests.
Fetch and rebase before changes. Stop on rebase conflicts.

Run every gate in .hone-gates.json before pushing. Add meaningful tests for
OAuth state, expiry, token handling and error behavior. Use in-process doubles
for unit tests. Live integration tests must use an Intuit sandbox company.

Never write credentials or tokens to plaintext files, command arguments,
logs, test artifacts or documentation. Use macOS Keychain or AWS Secrets
Manager. Do not change live credentials or deploy from autonomous tasks.

This repository is public. Never put a client's name, records or company ID in
code, tests, documents, examples or commit messages. Use invented names such as
`acme`. Keep client exports outside this repository.

The broker runs in AWS ca-central-1. Public pages must describe the app as it
is: Mojility and its clients use it to connect their QuickBooks companies. Do
not invent controls, certifications or completed tests for the Intuit
questionnaire. Proposed privacy and license text needs owner review before
publication.

## Access rules

Intuit's approval always gives read and write access. This CLI is the only
thing that makes a company read-only, so these rules are its main safety
property. Keep them structural and keep their tests.

- Every company starts with no grants. A grant covers one operation on one kind
  of document, for one company.
- `Reader` in `src/qbo/api.rs` serves every read command and can only send GET.
  Do not add another way to send a request to the accounting API.
- The one accounting POST needs a `WritePermit`. `WritePermit::check` in
  `src/qbo/permit.rs` is its only constructor. It needs no network, so a refusal
  comes before any token refresh or request.
- A write must name its company with `--company`. The QBO_COMPANY variable and
  the single-company default do not count.
- Production writes stay disabled until the owner decides otherwise.
- `qbo company allow --apply` needs a person to type the company's name at a
  terminal. Do not add `--yes` or any other bypass. AI agents run this CLI, and
  an agent must not be able to widen its own permission.
- Never remember a current company. Each command settles on one and prints it,
  so that work for different clients does not mix.
- Do not run `qbo company allow`, or edit the secret store to the same effect,
  on the owner's behalf. Ask the owner.

## Boundaries and tests

`App` in `src/app.rs` holds everything outside the process: secret store,
configuration, locks, clock, console and HTTP. Tests use the doubles beside each
trait. `cargo test` opens no socket and touches no Keychain entry, real clock or
file. Tests that need real files carry `#[ignore = "integration: ..."]`. Run them
on purpose with `cargo test -- --ignored`.

## Design intent: minimal input, QBO defaults, explicit overrides

This applies to every feature built onto QuickBooks Online. Preserve the
experience of giving QBO minimal input and having it fill in the details.
Our integration should make that experience available to the owner.

- Treat QBO as the source of truth for customers, products and services,
  descriptions, prices, currency, payment terms and tax configuration. Find
  and reuse existing records before proposing new ones.
- Start with the owner's intent, such as a customer, service and quantity.
  Resolve the rest from QBO's saved settings. Ask only for missing or
  ambiguous information. Do not require the owner to re-enter known details.
- Prefer QBO's native defaulting and calculation behavior. Where the API
  requires explicit fields, read the corresponding values from QBO and
  populate them. Do not assume the API inherits every default that the UI
  applies; verify the behavior in the sandbox.
- Let QBO handle tax calculations and its business rules. Do not build a
  parallel tax engine. If QBO cannot supply a result before creation, label
  it as pending and explain the limitation. Do not present our calculation
  as a QBO-confirmed amount or create a record just to obtain a preview
  without the owner's approval.
- Keep overrides explicit and exceptional. Show which values come from QBO,
  which the owner supplied, and which override saved defaults. A transaction
  override must not silently change a customer, item or company setting.
- Present the resolved document for owner review before creation. Sending
  requires separate approval of the final QBO document and its recipients.
  Review should make meaningful choices and exceptions clear, rather than
  make the owner confirm every inherited field separately.

(Stacey, 2026-10-19: design intent for all QBO integration work.)
