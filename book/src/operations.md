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

The `cargo test --locked` gate runs `contracts/credential-store-v2.rs` through
the CLI credential API with an in-process Secret Service double. The same
contract runs against GNOME Keyring in the isolated Linux provider lab.
The lab requires Bash, GNOME Keyring, `gdbus`, `dbus-run-session` and
`dbus-monitor` in addition to the usual Rust build prerequisites. Each run
uses a private bus and disposable home with synthetic records. The monitor
captures only `OpenSession` calls. The fixture uses GNOME's noninteractive
unlock method to read records between mixed-lock operations, then restores
the lock before the next CLI call.

```sh
rustup run 1.99.1 tools/credential-store-lab.sh d94bd5dc1193ce9f2448007aaf464eb095fdfc50
rustup run 1.99.1 tools/credential-store-lab.sh working-tree
```

Contract v2 SHA-256 is
`7fb5fde2d4621999835ed3f030003f02138760db7486dd06738601fc96813963`.
Verification used Rust 1.99.1 on Ubuntu 24.04.4 with these revisions.

| Revision | In-process duplicate diagnostics | GNOME Keyring 46.1 lab |
| --- | --- | --- |
| `d94bd5dc1193ce9f2448007aaf464eb095fdfc50` with keyring 3.6.3 | Passed with the legacy provider import substituted by the double | Passed, 88 plain sessions |
| `b67b71d2b6eb62897b32640518b9d353c5727caf` count-only implementation | Rejected by the mixed-lock probe because the error omitted candidate metadata | |
| Corrected working tree over `b67b71d2b6eb62897b32640518b9d353c5727caf` | Passed | Passed, 78 plain sessions |

The corrected Secret Service source SHA-256 was
`7903a60392d6e9916f383fc3ebe76f6b02f07ed78fec0b2d62c5eb3db195ac4a`.
The corrected lockfile SHA-256 was
`ce3e6d5eb9fb016d683507ecd3c1c11bee7db4a0b975c79e81477a7ec171065b`.

Both in-process runs exercised duplicate lookup, update and deletion in each
search scope, with mixed locked and unlocked tagged records. Fault injection
separately returned a locked error reading attributes and a prompt error
reading labels. Each operation propagated the storage error with its original
provider cause and preserved every record's identity, metadata and value.

Both real-provider runs verified duplicate errors against the actual labels
and attributes in both search scopes, including a tagged pair split between
locked and unlocked collections. Both verified record preservation after
every rejection. They also verified tagged precedence, default-collection
fallback, in-place rotation, fresh writes, deletion, missing entries and the
storage error when the default collection is absent. Session counts include
the fixture driver's calls. The metadata failures were injected in-process.

Both credential modules also type-checked for `aarch64-apple-darwin` with
Rust 1.100.1. macOS selects the User (login) Keychain. The prior migration
type-checked iOS, FreeBSD and the Windows fallback, and checked OpenBSD by
source and target dependency resolution. iOS uses generic passwords,
FreeBSD and OpenBSD select the same Secret Service adapter, and fallback
targets use nonpersistent entries. Native-provider verification ran on Linux.

All six repository gates passed on the corrected working tree.
`cargo audit --deny warnings` scanned 239 locked crate dependencies with
RustSec database revision `de4a3c7e9234de943aab02d2def9a317873c6dc4`.
It reported no advisories or denied warnings. The broker audit checked its
seven pinned direct and transitive Python runtime packages using
`pip-audit` and reported no known vulnerabilities. The Python audit covers
runtime dependencies. Neither audit used advisory suppressions.
