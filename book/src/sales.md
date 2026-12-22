# Create and send estimates and invoices

This release prepares Canadian service estimates and invoices, creates them, and
sends them. Creating and sending are separate steps, and each needs an exact
proposal that the operator has read. It does not create customers, items or
payments, and creating a document never sends an email.

Every `qbo document` command works with sandbox companies only. A proposal shows
customers, amounts and addresses, and production records are never printed. The CLI
refuses a production company, or a saved proposal for one, before any request.

## Before you start

The company must allow the kind of write. The owner grants it at a terminal:

```sh
qbo company allow acme-sandbox create-estimate --apply
```

See [Allow writes](connect.md#allow-writes). Planning only reads, so it needs no
grant.

Find the QuickBooks IDs of the records to use:

```sh
qbo records list customer --company acme-sandbox
qbo records list item --company acme-sandbox
qbo records list tax-code --company acme-sandbox
qbo records list term --company acme-sandbox
```

Customer, item, tax code, tax rate and term must be active. Choose the tax code
for the service and the customer. The CLI does not decide which tax applies and
gives no tax advice.

## Plan a document

Write `service.json`. Money is decimal text, and quantity is a positive whole
number:

```json
{
  "customer": "10",
  "date": "2026-10-19",
  "due_date": null,
  "terms": null,
  "recipient": "owner@example.invalid",
  "note": "Service proposal",
  "lines": [
    {
      "item": "20",
      "description": "Consulting",
      "quantity": 2,
      "rate": "100.05",
      "tax_code": "30"
    }
  ]
}
```

```sh
qbo document plan estimate service.json --company acme-sandbox
```

- An invoice needs `due_date`, on or after `date`, and can have an existing `terms`
  ID. An estimate has neither.
- `recipient` is stored on the document and can be null. Nothing is sent to it.
- When the company uses custom transaction numbers, give `doc_number`, with at
  most 21 letters, digits, hyphens or underscores. The CLI checks that no document
  of the same kind has that number. When it does not, leave `doc_number` out and
  QuickBooks assigns one.
- An unknown field is an error.

The command reads the company, its preferences and every record that the document
refers to. It saves the proposal and prints it. For example, with invented values
and without the JSON body:

```text
REVIEW ONLY: preparing or reviewing this proposal creates and sends nothing.
Operation:        create estimate (proposal format v1)
Environment:      sandbox
Company:          Example Sandbox CA (realm 123, country CA, home currency CAD)
Customer:         Review Customer (ID 10)
Date:             2026-10-19
Currency:         CAD
Bill email:       owner@example.invalid (stored on the document; creation sends no email)
Note to customer: Service proposal
Lines:
  1. Consulting
     Item Consulting (ID 20): 2 x 100.05 = 200.10 CAD
     Tax code GST (ID 30): GST 5% (rate ID 40) at 5%
Tax basis:        amounts exclude tax (GlobalTaxCalculation TaxExcluded); estimate rounds half up per rate on the aggregate base
  GST 5% (rate ID 40): 5.00% of 200.10 = 10.01 CAD
Subtotal:         200.10 CAD
Estimated tax:    10.01 CAD
Estimated total:  210.11 CAD
Request at execution: POST /v3/company/123/estimate?minorversion=75&requestid=<new UUID, journaled before sending>
```

The digest at the end identifies the proposal. It covers the values shown, the
company and the records they came from, so any change gives another digest.

## Create the document

```sh
qbo document execute DIGEST
qbo document execute DIGEST --company acme-sandbox --apply
```

Without `--apply` the command shows the whole proposal and what has happened to it,
and uses no network. It also says what stands in the way, such as a missing grant.

With `--apply` it executes exactly that proposal. Before any request, and before it
refreshes a token, it checks that:

1. the command names the company with `--company`. The `QBO_COMPANY` variable and
   the only connected company do not count here
2. the company is a sandbox company, and the one that the proposal is for
3. the company allows this operation on this kind of document

Then it reads the records again. If anything differs from the proposal, it stops
and you plan again. The document number is checked again as well, although this
cannot stop somebody else from using the number a moment later.

There is no `--yes`.

## Send the document

Sending is a proposal of its own:

```sh
qbo document plan-send estimate DOCUMENT_ID --recipient ap@example.com --company acme-sandbox
qbo document execute SEND_DIGEST --company acme-sandbox --apply
```

The proposal shows the document as it is in QuickBooks, with its final totals, and
the recipient. It says so when the recipient differs from the document's own bill
email. Permission to create does not include permission to send.

Only an unsent document that this CLI created can be sent, and only while nobody
has changed it since. QuickBooks increases the document's `SyncToken` on every
edit, and the CLI compares it. The check and the sending are two requests, so do
not edit the document at the same time. Handle an edited document in QuickBooks.

## When the outcome is unknown

The CLI never repeats a write. A timeout, a lost connection, an error status or a
crash can leave a write that QuickBooks may or may not have done. The command then
says that the outcome is unknown, and `execute` refuses to run that proposal again.

Find the document in QuickBooks, for example by customer, date and amount. Then
record what you found:

```sh
qbo document execute DIGEST
qbo records show estimate DOCUMENT_ID --company acme-sandbox
qbo document reconcile DIGEST --id DOCUMENT_ID --company acme-sandbox
```

`reconcile` only reads. It records a created document when every proposed field and
line matches it and it has not been sent. It records a sent document when QuickBooks
reports it as sent. Otherwise it records nothing.

If the document does not exist, the attempt stays on record and the CLI will not
create the same content again, not even from a new proposal. Create that document
in QuickBooks. If a document was not sent, send it in QuickBooks.

## The journal

Proposals, attempts, request IDs and results are in a private `qbo-sales` folder in
the platform's local data folder. It holds business data and no tokens. Do not
delete it to repeat an operation: it is what prevents a second write. It covers one
machine, so do not execute the same proposal from two machines.

The CLI records each attempt on disk before it sends the request, and each write
carries its own request ID. If the disk fails at that moment, an attempt can be on
record although nothing was sent. Reconcile it in the same way.

## Limits

- Canadian companies with CAD as home currency and sales tax set up. The company
  may use multicurrency, but the customer and the document must be in CAD.
- Service items only. No projects, inventory, discounts, deposits or tax-inclusive
  prices.
- Tax codes with one percentage rate on the amount, zero percent included. No
  compound or special taxes, and no codes with several rates. A rate with an
  effective date is accepted when it has one date, at midnight, not after the
  document's date, and agrees with the current rate.
- At most CAD 999,999,999.99, calculated in whole cents. The tax estimate rounds
  half up per rate. QuickBooks calculates the final tax, so check the totals in the
  send proposal.

## What has been verified

`contracts/qbo-sales-v1.json` holds the requests and answers that this CLI relies
on, for minor version 75. The tests derive their transport from it. Intuit is an
external vendor, so nobody has run the contract against its side. Creating and
sending have not been tried on a live sandbox company yet.

Intuit's references:
[Canadian and other non-US tax](https://developer.intuit.com/app/developer/qbo/docs/develop/tutorials/manage-sales-tax-for-non-us-locales),
[TaxCode](https://developer.intuit.com/app/developer/qbo/docs/api/accounting/all-entities/TaxCode),
[Invoice](https://developer.intuit.com/app/developer/qbo/docs/api/accounting/all-entities/invoice)
and
[Estimate](https://developer.intuit.com/app/developer/qbo/docs/api/accounting/all-entities/Estimate).
