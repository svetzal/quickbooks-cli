# Changelog

## Unreleased

### Several companies

This release does not read the configuration or credentials of earlier
single-company versions, and there is no migration. Disconnect with the old
version before you install this one.

- Connect any number of QuickBooks companies, each under a name, with
  `qbo company connect` and `qbo company invite`. An invitation is a link that a
  client opens to approve the connection. Add `list`, `show`, `disconnect` and
  `remove`.
- Every company starts read-only. `qbo company allow` and `disallow` control four
  kinds of write for each company. `allow` needs a person at a terminal and has no
  bypass. Production companies cannot be given grants.
- Choose the company with `--company`, `QBO_COMPANY`, or by having only one. Each
  data command prints the company, environment and access. Nothing remembers a
  current company.
- Add `qbo setup`, which creates the operator key that the broker now needs.
- Speak broker contract v3 only. A broker that serves v2 must be updated first.
- Reuse access tokens until five minutes before they expire, and lock each company
  while its tokens are refreshed. Earlier versions refreshed at every command.
- Remove `qbo auth` and `qbo customer`.

### Reading

- Add `qbo records list`, `show` and `kinds` for 28 kinds of record. Paging
  continues past 1000 records and fails if a record comes twice.
- Add `qbo query` for a single SELECT statement.
- Add `qbo report list` and `run` for sixteen QuickBooks reports.
- Add `qbo export`, which writes JSONL files and a manifest and compares every
  count with QuickBooks.
- Never print the records of a production company. `records list`, `records show`,
  `report run` and `query` need `--output FILE` for one, which writes a new private
  file. `company connect` and `company show` leave out its name, details and ID.
- Refuse a file or export folder in a Git working tree for a production company.
- Show QuickBooks' fault code and message, and its `intuit_tid`, in errors.
- Allow 120 seconds and 64 MiB for QuickBooks data. The broker's limits stay at 15
  seconds and 1 MiB.

### Estimates and invoices

- Refuse a production company in every `qbo document` command, planning included.
- Plan, create and send Canadian service estimates and invoices in sandbox
  companies. A proposal is saved under the digest of its content, and
  `qbo document execute DIGEST --apply` executes exactly that proposal.
  Without `--apply` it shows the proposal and its state. This replaces `review`,
  `approve` and the old `execute`, and `records show` replaces `document lookup`.
- A write needs `--company` on the command line and a grant for that operation. Both
  are checked before any request.
- Keep a private journal of each attempt, on disk before the request is sent. A
  confirmed result is replayed, an unknown outcome is never retried, and
  `qbo document reconcile` records what a read confirms.
- Creating a document never sends an email. Only an unsent document that this CLI
  created, and that nobody has changed since, can be sent.

### Other

- Add `qbo --version`.
- Remove direct OAuth mode: the localhost callback, `--client-id`,
  `--client-secret-stdin`, `--redirect-uri` and `--callback-bind`. The app's keys
  live only in AWS Secrets Manager, so the broker is the only way to connect.
- Pass no secret on the command line or in the environment. Errors never contain
  tokens.

### Broker

- Serve sandbox and production from one deployment, named in each request. Require
  an operator key on every POST. Add invitation links that last 7 days.
- Add the public pages. Their current text needs the owner's approval before it is
  deployed.
- Authenticate polling with a bearer header, and exchange a code and deliver tokens
  at most once.
- Add revocation. Answer HTTP 401 `reconnect_required` when Intuit rejects a refresh
  token.
- Test the CLI and the broker against one shared contract. Add CI gates, dependency
  audits and a runtime-only package. `deploy.sh` refuses regions other than
  ca-central-1.
