# Install and connect companies

`qbo` works with any number of QuickBooks companies. Each one gets a short name
that you choose, such as `acme`. Names have lowercase letters, digits and
hyphens, with 40 characters at most.

## Install

Build with Rust 2024 tooling. CI uses Rust 1.101.0. On Linux, first install
`pkg-config` and `libdbus-1-dev`.

```sh
cargo install --locked --path .
qbo --version
```

Tokens go to the login Keychain on macOS, and to the Secret Service on Linux,
FreeBSD and OpenBSD. The Secret Service must be running and unlocked. There is no
plaintext storage for tokens.

This release does not read the settings or credentials of the earlier
single-company releases. If one of those is connected, disconnect with that
release first. Then delete its `config.toml` and continue here.

## Set up this machine

```sh
qbo setup --broker-url https://qbo-auth.mojility.ca
```

This creates a random operator key, stores it in the secret store and prints its
SHA-256 fingerprint. The key itself is never printed. Add the fingerprint to
`OPERATOR_KEY_SHA256S` in the broker's `deploy.env`, and have the owner deploy
the broker. Until then the broker refuses this machine.

Run `qbo setup` again to print the fingerprint again. `qbo setup --rotate`
replaces the key, and the new fingerprint must then be deployed.

The broker holds the Intuit app's client secret, which never reaches this
machine. There is no other way to connect.

## Connect a company yourself

```sh
qbo company connect acme-sandbox --environment sandbox
```

The command opens Intuit's page and waits up to ten minutes. Say which
environment you mean each time. There is no default, because a production company
holds real books. Add `--no-open-browser` to print the address only.

## Invite a client

```sh
qbo company invite acme --environment production
```

This prints a link and its expiry, 7 days later. Send the link to a primary admin
or company admin of the client's company. The command contacts nobody. While the
link is pending, the same command prints it again.

After the client approves, collect the connection before the link expires:

```sh
qbo company connect acme
```

This asks the broker once. If the client has not approved yet, it says so and
exits with an error status.

## Check that it is the right company

The person at Intuit's page chooses the company, so a wrong choice is possible.
After either path the CLI reads the company's details, which also proves that the
connection works.

For a sandbox company it prints the legal name, company name, country, environment
and access. Check them.

For a production company it prints the environment and access only, because AI
agents run this CLI and read its output. A person must confirm the company. Write
its details to a file, and have that person read the file:

```sh
qbo records show company-info --output ~/acme-company.txt --company acme
```

If it is the wrong company, run `qbo company disconnect acme --apply`.

The CLI refuses two mistakes, and the connection that worked before stays as it
was:

- The approved company is already connected under another name. Use that name.
  The new approval is not revoked, because Intuit would then end access for the
  existing connection too. Do not disconnect the app in QuickBooks for the same
  reason.
- The name already belongs to a different company. The CLI revokes the new
  approval through the broker. Choose another name, or disconnect the old company
  first.

## See and end connections

```sh
qbo company list
qbo company show acme
qbo company disconnect acme
qbo company remove acme
```

`list` uses no network. `show` also reads the company's details from QuickBooks, so
it tests the connection. For a production company it says that QuickBooks answered,
and leaves out the details and the company ID.

`disconnect` asks Intuit to revoke access, then removes the tokens, grants and
settings from this machine. If the revocation is not confirmed, everything stays
so that you can try again. `remove` clears this machine only and does not revoke
Intuit's authorization. It also discards a pending invitation. Both show what
they would do until you add `--apply`.

Intuit authorizes the app per company. If the same company is connected on
another machine, expect a disconnection here to end access there too.

## Allow writes

Every company starts read-only. Intuit does not offer a read-only approval: it
always grants read and write access. The limit is this CLI's own, so anyone who
holds the token could bypass it.

```sh
qbo company allow acme-sandbox create-estimate send-estimate
qbo company disallow acme-sandbox send-estimate --apply
```

The kinds are `create-estimate`, `send-estimate`, `create-invoice` and
`send-invoice`. Grant only what the client has agreed to. Without `--apply` both
commands show the change.

`allow --apply` also asks a person to type the company's name at a terminal, and
no flag skips that. Other tools accept `--yes` for such questions. This one does
not, because AI agents run this CLI and an agent must not be able to widen its own
permission. It is a safeguard against mistakes and not a security boundary: a
program that controls a terminal, or that can edit the secret store as you, could
get past it.

Production companies cannot be given grants in this release.
