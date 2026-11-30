# Homebrew packaging

The two formulas here are the **source of truth**; the published copies live in
[dialecticch/homebrew-orbit](https://github.com/dialecticch/homebrew-orbit)
(`Formula/`), which is also where the release workflow mirrors the tarballs.
Edit here; `release.yml` syncs there. That makes the tap `dialecticch/orbit`,
so the install path is `brew install dialecticch/orbit/orbit-mcp[-readonly]`.

**`MakinaHQ/homebrew-tap` is NOT this tap.** It is a separate, stale repo whose
newest makina formula is a pre-rebrand readonly formula pinned to
`v0.1.0-rc.1`, pointing at a repo that is now private. Nothing syncs to it.
Installing from `makinahq/tap` 404s — do not cite it anywhere. They follow the tap's house style:
prebuilt release tarballs (`<name>-<target-triple>.tar.xz`), version-pinned,
sha256 per platform — no source builds. macOS arm64 is the only packaged
target today (matches the release workflow).

## The tap's public README

`TAP-README.md` is the tap's README, published verbatim as the tap's
`README.md` by `release.yml`'s tap-sync step on every tag, next to the
formulas. It is public, so it holds only user-facing content: keep notes about
it here, never in the file. It carries no version, sha256 or tag, so nothing
substitutes into it and the release's placeholder check does not cover it. If
it ever needs version-dependent text, that value must come from the release,
as the formulas' does, and never be hand-maintained.

## Release → formula flow

1. Tag `vX.Y.Z` (or `vX.Y.Z-rc.N`); the `release` workflow builds both
   variants on macos-15, verifies `--version` output (variant + tag match),
   and uploads `orbit-mcp-aarch64-apple-darwin.tar.xz`,
   `orbit-mcp-readonly-aarch64-apple-darwin.tar.xz`,
   `orbit-mcp-x86_64-unknown-linux-gnu.tar.xz`,
   `orbit-mcp-readonly-x86_64-unknown-linux-gnu.tar.xz`, `SHA256SUMS` and
   `BUILD-INFO` (the Linux pair is built on ubuntu-24.04).
   A tag without a `-` suffix is a regular release; one with it is marked a
   prerelease.
2. The same workflow's tap-sync step runs `sync-tap.sh`, which writes the
   tag's `version` and the two `sha256` values from `SHA256SUMS`, and commits
   both formulas into the tap repo's `Formula/`. This happens for stable tags
   only; a prerelease renders and checks the formulas without publishing them,
   and users download it from the release page. Nothing is done by hand.

## Known constraints (deliberate honesty)

- The main repo is PRIVATE, so its release assets are not anonymously
  fetchable. **This is solved**, not outstanding: `release.yml` mirrors both
  tarballs and `SHA256SUMS` into the public dist repo and rewrites each
  formula's `url` to point there. Verified anonymously on v0.5.2-rc.12 — the
  downloaded bytes hash to the formula's `sha256`.
- Both formulas install a binary named `orbit-mcp` (the skills and
  MCP registrations rely on that one command name), so a machine is
  read-only or read-write, not both. Each formula refuses at install time
  when the other is installed, and says how to switch (uninstall first). It
  checks the other's `opt` prefix and deliberately does not declare the
  other formula as a conflict: that made Homebrew load the sibling formula,
  which a tap trusted only for one formula refuses.
- **Dependency licensing:** the `transpiler` crate (git dependency,
  github.com/MakinaHQ/transpiler) is public but currently has **no
  license file** (`NOASSERTION`). That blocks nothing for prebuilt-binary
  distribution by MakinaHQ itself, but it must be resolved before inviting
  third parties to build from source (`cargo install --git …`), which the
  docs advertise. Tracked as an open packaging item.
