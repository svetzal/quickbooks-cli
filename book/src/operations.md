# Operate and disconnect

```sh
qbo customer list
qbo customer list --name Adam --all --format json
qbo auth disconnect
```

Customer reads and broker polling retry HTTP 429, 500, 502, 503 and 504 at
most three times with delays of 1, 2 and 4 seconds. Other errors and
transport failures return immediately. Each HTTP call has a 15 second
limit and a 5 second connect limit. Polling is limited to 150 rounds.
Token exchange, refresh and revocation are never retried automatically:
a failure may mean the remote operation already happened. Reconnect with
`qbo auth login` when authorization is rejected, expired, or a one-time
token delivery response is lost. When Intuit rejects a refresh token as
expired or revoked (`invalid_grant`), the broker answers HTTP 401
`reconnect_required` and the CLI asks you to log in again. Other upstream
failures stay a generic HTTP 502 and are not a reason to reconnect.

`qbo auth disconnect` asks Intuit to revoke access before removing local
credentials and configuration. Broker and direct connections behave the
same way: local auth is removed only after revocation is confirmed. Any
failure or unconfirmed result preserves local auth so you can retry, or
disconnect through QuickBooks Connected Apps and then run `qbo auth logout`. If local
cleanup fails after remote success, resolve the secret-store error and use
`qbo auth logout` to finish local removal. `logout` alone only removes local
auth; it does not revoke the Intuit connection.

Client secrets and tokens are stored in the platform secret store. Config
contains connection metadata only. Do not redirect secret-store output to
files, enable HTTP body logging, or share authorization callback URLs.

## Broker protocol migration

The executable contract is `contracts/broker-v2.json`. Version 2 polling
uses `Authorization: Bearer <poll secret>` and rejects version 1's
`poll_secret` query parameter. Upgrade the CLI and start a fresh login;
existing pending sessions should be abandoned. There is no insecure query
fallback. Optional connection metadata in older responses remains readable.
The server identifies the protocol using `x-qbo-contract-version: 2`.

Callback and delivery claims are conditional and permit at most one code
exchange and one token delivery. Delivery is not recoverable after a lost
response; start login again. DynamoDB TTL deletion is asynchronous, so
expiry is also enforced by application checks. See the broker deployment
README for the owner-operated deployment and remaining sandbox checks.

For read-only accounting lookups and separately approved sandbox document
creation/sending, see [Review estimates and invoices](sales.md).

## Credential backend maintenance

The CLI uses service `mojility-qbo-cli` with accounts `client-secret`,
`access-token`, `refresh-token` and `realm-id`. On Linux, FreeBSD and OpenBSD,
it opens a plain session with the local Secret Service over D-Bus. It first
looks across all collections for the service and username with `target=default`.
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
versioned contract through the CLI's `get_realm_id`, `set_realm_id` and
`delete_all` functions. On Linux, run them from a checkout with Git history
using the project's Rust and D-Bus build prerequisites, Bash and Python 3.

```sh
rustup run 1.99.1 cargo test --locked secrets::secret_service::tests
rustup run 1.99.1 tools/credential-store-replay.sh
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
three CLI operations propagated a storage-access error containing the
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
rustup run 1.99.1 tools/credential-store-lab.sh d94bd5dc1193ce9f2448007aaf464eb095fdfc50
rustup run 1.99.1 tools/credential-store-lab.sh working-tree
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

#### Verification for work item `wi_be757193fe4e615777daee0f`

Tested on Ubuntu 24.04.4 with Rust 1.99.1 and GNOME Keyring 46.1. The replacement
candidate is the working tree over preserved commit
`bf98b169339bdddbdcfeb1b974c65b4360ac2ee1`, based on main at
`d94bd5dc1193ce9f2448007aaf464eb095fdfc50`.

| Revision | In-process credential contract | GNOME Keyring lab |
| --- | --- | --- |
| Legacy `d94bd5dc1193ce9f2448007aaf464eb095fdfc50` with keyring 3.6.3 | Passed all 4 replay tests | Passed, 90 plain sessions |
| Replacement over `bf98b169339bdddbdcfeb1b974c65b4360ac2ee1` | Passed, including all 12 metadata-fault cases | Passed, 80 plain sessions |
| Count-only `b67b71d2b6eb62897b32640518b9d353c5727caf` | Rejected, exit 101. Returned only the duplicate count where the contract required candidate metadata or the original provider error. | |

Session counts include calls from the fixture driver. The count-only check
used the archived lookup with the same test transport and contract. The
replacement passed the three credential duplicate tests.

| Input | SHA-256 |
| --- | --- |
| Contract v2, `contracts/credential-store-v2.rs` | `4db82ff43c1e7a8f05d63ea11cad600d099b59335d43c6ce169c322e2a30220d` |
| Shared fixture types, `contracts/credential-store-fixture.rs` | `7d244d71d27c6cb0ccfa811bf0244dc1672292155865be67554b3500b05f2082` |
| Replacement Secret Service adapter | `862f9b0ee03a055f1a5da17c7ed3653e20bb1d633dda05fc291d226b12f2e28b` |
| Replacement `Cargo.lock` | `ce3e6d5eb9fb016d683507ecd3c1c11bee7db4a0b975c79e81477a7ec171065b` |

| Required gate | Candidate result |
| --- | --- |
| `format` | Passed |
| `lint` | Passed with warnings denied |
| `test` | Passed, 52 tests |
| `credential-legacy-replay` | Passed, 4 tests |
| `broker-test` | Passed, 13 tests |
| `rust-audit` | Passed, no advisories or denied warnings across 239 locked crate dependencies |
| `python-audit` | Passed, no known vulnerabilities across 7 pinned broker runtime dependencies |

The Rust audit used RustSec database revision
`de4a3c7e9234de943aab02d2def9a317873c6dc4`. The Python audit used `pip-audit`
on the pinned direct and transitive runtime dependency export. Both checks
ran with the project's audit configuration.

The supplemental `cargo deny check` passed advisories, bans and sources. Its
default license check exited 4 because the repository has no Cargo Deny
license policy. It flagged licenses including MIT and Unicode-3.0 as lacking
an explicit allow entry.
