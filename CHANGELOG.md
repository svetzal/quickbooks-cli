# Changelog

## Unreleased

- Remove direct OAuth mode: the localhost callback, `--client-id`,
  `--client-secret-stdin`, `--redirect-uri` and `--callback-bind`. The app's keys
  live only in AWS Secrets Manager, so the broker is the only way to connect.
- Add read-only accounting reference/document lookups and constrained CAD service
  estimate/invoice proposals with decimal money and explicit tax codes.
- Add digest-bound, separate review/approval/execution for sandbox creation and
  sending; production writes are disabled and creation never requests email.
- Add a private durable execution journal and UUID request IDs; replay returns
  confirmed results, ambiguous outcomes require manual reconciliation, and POSTs
  are never automatically retried. Sending requires its own current document review.
- Add the qbo-sales-v1 consumer contract and in-process HTTP tests. Intuit provider
  verification and owner-reviewed Sandbox Company CA fe63 creation/sending remain
  outstanding. No live write or owner approval is claimed.
- Print proposals as human-readable reviews: company identity, customer, line
  quantity/rate/amount, tax codes and rates, a per-rate tax estimate, totals,
  dates, note, recipient, exact request and digest. Send reviews flag a recipient
  that differs from the document's bill email.
- Bind each approval record to the digest, proposal format, operation, kind,
  environment and realm. Approval is refused unless the active connection is the
  proposal's sandbox company; approval files cannot be moved to another proposal.
- Add read-only `qbo document reconcile DIGEST --id DOCUMENT_ID` for unknown
  outcomes. It records a created document only when it matches the approved
  payload, and a send only when QuickBooks reports `EmailSent`. It never POSTs.
- Check the send-time "created by this release" record with `Id` and `SyncToken`
  instead of comparing whole response bodies.
- Declare the already-locked ring 0.17.14 dependency for SHA-256 proposal digests;
  keep this manifest/lockfile adjustment separate during finalization.


- Add proposed internal-use broker pages and clean callback result redirects.
  Privacy and application terms require owner review before publication.
- Protect polling with a bearer header and conditional exchange/delivery
  claims; reject legacy query polling. Upgrade the CLI and restart login.
- Add broker revocation and `qbo auth disconnect`; retain local auth on
  revocation failure. Local logout still does not revoke authorization.
- Replace direct secret arguments/environment input with stdin or the
  platform secret store. Bound HTTP calls and read retries; sanitize errors.
- Verify the shared v2 broker contract on both sides with in-process tests.
  Add CI gates, dependency audits and runtime-only deployment packaging.
- Update locked anyhow, quinn-proto, rustls and affected transitive packages
  to address dependency audit findings. Keep dependency upgrades separable
  from the OAuth correction when finalizing commits.
- Return HTTP 401 `reconnect_required` from broker refresh when Intuit
  rejects the refresh grant, so the CLI gives reconnect guidance instead
  of a generic retry message. Contract case added; both sides verify it.
- Make direct and broker `qbo auth disconnect` share one tested path that
  keeps local credentials unless revocation is confirmed.
- Default broker documentation and the `/connect` page to the sandbox
  environment. `deploy.sh` now refuses regions other than ca-central-1 and
  passes `QBO_ENVIRONMENT` (default `sandbox`) to the stack.
- Add broker tests for oversized or malformed callback, path and poll input,
  and for result pages that never echo authorization parameters.
- Document that `pages.json` is an unserved owner draft with statements that
  still need owner confirmation.

No deployment, credential changes, Intuit form submission or live sandbox
verification is included.
