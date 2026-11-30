# Contributing

Dialectic Orbit's source is published for transparency: anyone can read what
the software does before letting it act for a wallet. It is licensed under the
Business Source License 1.1 (see [LICENSE](LICENSE)); it is source-available,
not open source.

## Issues

Issues are welcome: bug reports, unclear behaviour, mistakes in the
documentation and questions about how something works. Please include the
output of `orbit-mcp --version`, what you did, what you expected and what
happened. Never include keys, seed phrases, access keys or network connection
URLs that carry a key.

Security problems do not belong in a public issue. Report them as described in
[SECURITY.md](SECURITY.md).

## Code contributions

Outside code contributions are not accepted for now. Pull requests from
outside Dialectic will be closed without review; please open an issue instead
and describe the change you would like to see.

## Building

The pinned toolchain is in `rust-toolchain.toml`. `cargo build` builds the
read-write variant and `cargo build --no-default-features` the read-only one.
The owner page under `src/owner/web` is a committed bundle; rebuild it with
`scripts/build-owner-page.sh`.
