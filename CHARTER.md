# QuickBooks CLI

`qbo` connects QuickBooks Online companies to Mojility Inc.'s bookkeeping and
client work. It reads Mojility's own books and the books of client companies
that have approved the connection.

Every company starts read-only. The CLI can also create and send estimates and
invoices, but only the kinds of write that the client agreed to and the owner
granted for that company. In this release it writes to sandbox companies only.

AI agents write and run code around this CLI. The records of a production company
go to private local files only, where code processes them, and they are never
shown to an AI model. Records of sandbox companies are test data and are printed.

All companies connect through one Intuit app, Mojility Connect. The OAuth broker
keeps the app's client secret in AWS Secrets Manager. It passes tokens to the
CLI, which stores them in the platform secret store.

Intuit has no read-only permission for accounting data. Its approval gives read
and write access, and the read-only rule is enforced by this CLI alone. Anyone
who holds a company's token could bypass the rule, so the tokens need the same
care as write access.

The CLI does not process payments, give financial advice or train AI models.
QuickBooks stays the source of truth for the accounts.

Live accounting writes and sending documents need explicit operator intent.
Tests use in-process doubles. Live checks use sandbox companies.
