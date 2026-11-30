# Security policy

Dialectic Orbit prepares and sends transactions for wallets, so we treat
security reports with priority.

## Reporting a vulnerability

Please report privately. Do not open a public issue, and do not post details
in a public channel.

- On GitHub: open the repository's **Security** tab and choose **Report a
  vulnerability**
  (https://github.com/dialecticch/orbit-mcp/security/advisories/new).
- By email: security@dialectic.ch

Include, as far as you can:

- the version (`orbit-mcp --version`) and the variant (read-write or read-only);
- what an attacker could do, and what they need to do it;
- steps to reproduce, or a proof of concept that runs against a local fork;
- whether the problem is already public.

Never send keys, seed phrases, access keys or network connection URLs that
carry a key.

## Scope

In scope: the code in this repository and the released `orbit-mcp` and
`orbit-watchdog` binaries.

Please test only against wallets you own or control, or against a local fork.
Do not test against other people's wallets, and do not degrade services that
other people rely on.

## Supported versions

Security fixes are made for the latest stable release.
