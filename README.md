# QuickBooks CLI

`qbo` reads QuickBooks Online companies from the command line: Mojility Inc.'s
own books, and those of client companies that have approved the connection. It
can also plan, create and send estimates and invoices in sandbox companies.
Read [the charter](CHARTER.md) for its scope. The source is MIT licensed.

## Read-only means enforced here

Every company starts read-only. Intuit itself has no read-only permission for
accounting data: when a company approves the connection, Intuit grants read and
write access. This CLI is what keeps a company read-only. Its read commands can
only send GET requests, and a write needs a permission that the owner grants for
one company and one kind of document. Anyone who takes a token out of the secret
store could bypass that, so protect this machine as you would protect write
access. This release writes to sandbox companies only.

## Production records are never printed

AI agents run this CLI and read what it prints. The records of a production
company therefore go to private files on this machine and never to the terminal.
Records of sandbox companies are test data and are printed.

## Install and use

```sh
cargo install --locked --path .
qbo setup --broker-url https://qbo-auth.mojility.ca
qbo company connect acme-sandbox --environment sandbox
qbo records list customer
qbo report run profit-and-loss --from 2026-01-01 --to 2026-03-31
```

`qbo setup` prints a fingerprint that the broker must know before it accepts this
machine. To connect a client's company, send the client a link:

```sh
qbo company invite acme --environment production
qbo company connect acme
```

That company's records go to files outside any Git repository:

```sh
qbo records list invoice --since 2026-01-01 --output ~/acme-invoices.txt --company acme
qbo export ~/acme-2026-q1 --since 2026-01-01 --until 2026-03-31 --company acme
```

With more than one company connected, name the one you mean with `--company NAME`
or `QBO_COMPANY`. The CLI never remembers a current company.

- [Install and connect companies](book/src/connect.md)
- [Read records, reports and exports](book/src/reading.md)
- [Create and send estimates and invoices](book/src/sales.md)
- [Errors, recovery and maintenance](book/src/operations.md)

## Verification

Run every command in [.hone-gates.json](.hone-gates.json). Install `cargo-audit`
and uv for the security gates. `credential-legacy-replay` runs on Linux only.
Tests use in-process doubles and need no network, AWS credentials, secret store
or Intuit company. The audits need registry and advisory database access.

The Rust consumer tests and the Python provider tests verify the same
[executable broker contract](contracts/broker-v3.json). CI runs every gate,
prints the contract hashes and the tested commit, builds the docs and checks the
runtime archive. [Application status](APPLICATION.md) says what has been checked
against live services and what has not.

The [broker README](infra/qbo-auth-broker/README.md) describes packaging and
deployment, which the owner runs.

## License

MIT. See [LICENSE](LICENSE).
