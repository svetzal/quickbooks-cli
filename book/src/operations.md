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
service and username alone. Multiple matches in the selected scope produce
an error. Rotation updates the selected entry in place. New entries go into
the default collection with `target=default`.

Work item `wi_be757193fe4e615777daee0f` retired the expired `keyring` hold.
Keep the explicit Apple store with `keyring-core` and the direct
`dbus-secret-service` transport during nightly dependency maintenance. The
`keyring` 4.2.0 default Linux path resolves through `secret-service` 5.2.0 and
`zbus` 5, bringing in the crates flagged by RustSec advisories
`RUSTSEC-2026-0370`, `RUSTSEC-2026-0371` and `RUSTSEC-2026-0372`. The separate
`dbus-secret-service-keyring-store` 1.1.0 uses DH and lacks the default-collection
fallback. Run the executable contract when updating credential dependencies.

### Backend verification

The `cargo test --locked` gate exercises
`contracts/credential-store-v1.rs` through the CLI credential API and an
in-process provider double that accepts plain sessions and rejects DH.
The isolated provider lab runs the same contract through the real D-Bus
transport. Run it on Linux with the normal Rust build prerequisites, Bash,
GNOME Keyring, `gdbus`, `dbus-run-session` and `dbus-monitor`. Each invocation
creates a private session bus and a disposable home, seeds synthetic entries
and monitors only `OpenSession` calls.

```sh
RUSTUP_TOOLCHAIN=1.99.1 tools/credential-store-lab.sh d94bd5dc1193ce9f2448007aaf464eb095fdfc50
RUSTUP_TOOLCHAIN=1.99.1 tools/credential-store-lab.sh working-tree
```

The v1 contract SHA-256 was
`37e2cb497c75df78f3a4d4bb859d85642d292b8c6af0a54c8b1e69d2706c91d3`.
On Ubuntu 24.04.4 with GNOME Keyring 46.1 and Rust 1.99.1, the legacy commit
above and the replacement working tree based on it both passed. The
replacement lockfile SHA-256 was
`ce3e6d5eb9fb016d683507ecd3c1c11bee7db4a0b975c79e81477a7ec171065b`.
The lab observed `plain` on all 76 legacy and 67 replacement session openings,
including the fixture driver's session.

Both paths rotated isolated tagged, targetless and differently tagged matches
without changing their object paths. With coexisting entries, rotation
updated `session/2` and deletion removed it, leaving the original `login/4`
entry readable by fallback. With only the targetless `session/3` entry
present, lookup reported absence and deletion left it intact. A fresh write
created `login/5` with the expected service, username, `target=default` and
`application=rust-keyring`. Duplicates in either search scope retained
both identities and values after rejected reads, writes and deletes.
Removing the default collection produced a storage access error.

The legacy and replacement credential modules were type-checked for macOS,
iOS, FreeBSD and the Windows fallback. Source review confirmed the macOS User
(login) Keychain and iOS generic-password API, the same Secret Service
selection on FreeBSD and OpenBSD, and nonpersistent entries on fallback
targets. OpenBSD was checked by source and target dependency resolution.
Linux was the only native provider run.
