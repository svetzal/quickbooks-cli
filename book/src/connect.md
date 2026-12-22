# Install and connect

This is Mojility Inc.'s private internal bookkeeping integration. Customer
lookup is the only accounting command. It does not process payments, provide
financial advice or train AI models. QuickBooks remains the source of truth.

Build with Rust 2024 tooling (verification uses Rust 1.99.1). The project does
not yet declare an MSRV. On Linux, install `pkg-config` and `libdbus-1-dev`
first. macOS uses the login Keychain. Linux, FreeBSD and OpenBSD use the
configured Secret Service, which must be available and permit access to the
entries. Existing Keychain and Secret Service entries keep their identities.
No plaintext token storage is supported.

```sh
cargo install --locked --path .
qbo auth status
qbo auth login --broker-url https://qbo-auth.mojility.ca --environment sandbox
```

The owner approves the company on Intuit's page. Use only a separately
configured sandbox broker and sandbox company for live tests. The broker's
configured environment determines the resulting connection; the CLI flag
is a fallback for older responses. The public broker pages in this change
are proposals awaiting owner review and deployment.

The broker is the only way to connect. The app's client secret stays in AWS
Secrets Manager and never reaches this machine.
