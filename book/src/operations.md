# Errors, recovery and maintenance

## Tokens

Intuit's access token lasts about an hour. The CLI stores it with its expiry and
uses it until five minutes before that. Then it asks the broker for a new one.

Intuit replaces the refresh token when it is used, and one that was replaced can
stop working. A lock for each company therefore covers reading, refreshing and
storing, and a command that waited for the lock uses the tokens that the other
command stored. Commands may run in parallel, on one machine.

If new tokens cannot be stored, the command says so. The stored ones may then no
longer work. Fix the secret store and try again, and reconnect if Intuit refuses.

## What an error means

| Message | What to do |
| --- | --- |
| This machine is not set up yet | Run `qbo setup --broker-url URL`. |
| The broker does not accept this machine's operator key | Run `qbo setup`, add the fingerprint to `OPERATOR_KEY_SHA256S` in the broker's `deploy.env`, and have the owner deploy the broker. |
| The broker has no Intuit keys for the environment | The owner stores that environment's client ID and secret in AWS Secrets Manager. See the broker's README. |
| Intuit no longer accepts the authorization | Run `qbo company connect NAME --environment ...`, or send the client a new link with `qbo company invite`. Reconnecting the same company keeps its grants. |
| Another company is already connected under that name, or that company under another name | See [Check that it is the right company](connect.md#check-that-it-is-the-right-company). |
| The records of a production company are never printed | Add `--output FILE`, or use `qbo export DIR`. See [Printed or written to a file](reading.md#printed-or-written-to-a-file). |
| The file or folder is inside a Git working tree | Choose a place outside any Git repository. |
| `qbo document` works with sandbox companies only | Production writes are disabled in this release. |
| QuickBooks refused the request | The message has QuickBooks' fault code and text, and an `intuit_tid`. Intuit's support asks for that ID. |
| The outcome is unknown | See [When the outcome is unknown](sales.md#when-the-outcome-is-unknown). |

Messages never contain tokens or the contents of a record. The detail of a
QuickBooks fault is shown for query errors only, where it repeats your own
statement. Other details can hold record contents, so they are left out.

## Repeats and limits

Reads are repeated at most three times, after 1, 2 and 4 seconds, when QuickBooks
answers HTTP 429, 500, 502, 503 or 504. When QuickBooks refuses a token that has
not expired, the CLI gets one new token and tries once more. Refreshing, revoking
and writing are never repeated, because a lost answer can hide a request that
succeeded.

| | Broker | QuickBooks data |
| --- | --- | --- |
| Time for a request | 15 seconds | 120 seconds |
| Largest answer | 1 MiB | 64 MiB |

The broker hands over tokens once. If that answer is lost, connect again.

## Where things are kept

| What | Where |
| --- | --- |
| Tokens, company ID and grants | Secret store, service `mojility-qbo-cli`, account `company/NAME` |
| Pending invitation with its poll secret | Secret store, account `invitation/NAME` |
| Operator key | Secret store, account `operator-key` |
| Broker URL, names, environments and invitation expiry | `qbo/config.toml` in the platform's configuration folder |
| Locks | `qbo/locks` beside it |
| Proposals and results | `qbo-sales` in the platform's local data folder |
| Captured records | The file or folder that you name with `--output` or `export` |

Do not copy secret-store contents to files, and do not share the addresses that
Intuit's page returns to.

## Broker contract

The CLI and the broker both run their tests against `contracts/broker-v3.json`.
Version 3 needs the operator key on every POST and the environment in its body. The
CLI does not work with a broker that still serves version 2. The
[broker's README](https://github.com/svetzal/quickbooks-cli/blob/main/infra/qbo-auth-broker/README.md)
describes its deployment.

## Credential backend maintenance

On Linux, FreeBSD and OpenBSD, the CLI opens a plain session with the local
Secret Service over D-Bus. It first looks across all collections for the service and username with `target=default`.
If that search has zero matches, it looks in the default collection using
service and username alone. If lookup, rotation or deletion finds multiple
matches in the selected scope, it reports each item's label and attributes.
If the provider fails to read either field, the CLI reports the storage error
with the provider's cause. Both errors leave the matched records intact.
Rotation updates a unique entry in place. New entries go into the default
collection with `target=default`.

Work item `wi_be757193fe4e615777daee0f` retired the expired `keyring` hold.
Keep the explicit Apple store with `keyring-core` and the direct
`dbus-secret-service` transport during nightly dependency maintenance. The
`keyring` 4.2.0 default Linux path resolves through `secret-service` 5.2.0 and
`zbus` 5, bringing in the crates flagged by RustSec advisories
`RUSTSEC-2026-0370`, `RUSTSEC-2026-0371` and `RUSTSEC-2026-0372`. The separate
`dbus-secret-service-keyring-store` 1.1.0 uses DH and lacks the default-collection
fallback. Run the executable contract when updating credential dependencies.

### Backend verification

The `cargo test --locked` and `credential-legacy-replay` gates run the same
versioned contract, `contracts/credential-store-v2.rs`. The legacy release stored
its company ID in an account named `realm-id`, and the contract still uses that
name through three functions that exist only in test builds. How an entry is found
depends on the service and account together and not on which account it is, so the
comparison also covers the accounts above.

On Linux, run them from a checkout with Git history
using the project's Rust and D-Bus build prerequisites, Bash and Python 3.

```sh
rustup run 1.101.0 cargo test --locked secrets::secret_service::tests
rustup run 1.101.0 tools/credential-store-replay.sh
```

The replay runner extracts the legacy CLI source and lockfile from Git and
checks the locked registry versions of keyring (3.6.3) and dbus-secret-service
(4.1.0). It substitutes the Secret Service transport in a temporary build,
using the same in-process provider as the replacement tests and retaining the
upstream transport error type. The legacy CLI and keyring's lookup and error
handling run unchanged. The replay manifest and transport substitution exist
only in the temporary build.

Both implementations reported each ambiguous candidate's label and full
attributes. In tagged and default-collection fallback searches, each of the
three operations propagated a storage-access error containing the
original provider cause. The shared provider returned `Locked` for attribute
reads and `Prompt` for label reads. Every operation compared the record IDs,
collections, labels, full attributes and synthetic values before and after
the rejection. The tagged cases included both a locked and an unlocked match.

The same contract also runs against GNOME Keyring in the isolated Linux
provider lab. It requires Bash, GNOME Keyring, `gdbus`, `dbus-run-session` and
`dbus-monitor` in addition to the usual Rust build prerequisites. Each run
uses a private bus, a disposable home and synthetic records. The monitor
captures only `OpenSession` calls. The fixture temporarily unlocks the
collection to inspect records and restores the lock before the next CLI call.

```sh
rustup run 1.101.0 tools/credential-store-lab.sh 8907ff24e2fac48d6c1e588a27c6c32244df2dd6
rustup run 1.101.0 tools/credential-store-lab.sh working-tree
```

The lab verified tagged precedence, fallback, in-place rotation, fresh writes,
deletion, missing entries, and the storage error when the default collection
is absent. It also verified candidate labels, attributes and record
preservation in both search scopes, including mixed lock states. Attribute
and label faults were covered by in-process injection. Native provider
testing covered GNOME Keyring on Linux. macOS still selects the User (login)
Keychain with the same service and account names. The prior migration
type-checked macOS, iOS, FreeBSD and the Windows fallback, and checked OpenBSD
by source and target dependency resolution.
