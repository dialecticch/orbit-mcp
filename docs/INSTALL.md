# Installing Dialectic Orbit: the details

The [README](../README.md) has the short install path. This page keeps the
details: tap trust, the reporting-only build, Linux, other releases, the owner
page link and hand-written configs.

For setup itself, read [Setup and networks](https://docs.orbit.dialectic.com/latest/using/setup-and-networks/)
on the docs site. For updates, read [Updates](https://docs.orbit.dialectic.com/latest/using/updates/).

## Homebrew and tap trust

The read-write build, on a Mac with Apple Silicon:

```bash
brew tap dialecticch/orbit
# On Homebrew versions with tap trust, trust the formula you intend to install:
brew trust --formula dialecticch/orbit/orbit-mcp
brew install dialecticch/orbit/orbit-mcp
orbit-mcp --version
orbit-mcp init
```

On older Homebrew without `trust`, that command does not exist; omit it
there. Trusting the one formula is enough: neither formula makes Homebrew
load the other. Homebrew trust authorizes loading third-party formula code. It is
independent of whether a release is stable, and of an agent host's permission
policy. Trusting a read-only formula does not authorize a different read-write
formula or a local test tap. See [Homebrew Tap Trust](https://docs.brew.sh/Tap-Trust).

## Reporting-only build

For **reporting only**, use `orbit-mcp-readonly` as the final formula component
in both the trust and install commands:

```bash
brew trust --formula dialecticch/orbit/orbit-mcp-readonly   # skip on older Homebrew without trust
brew install dialecticch/orbit/orbit-mcp-readonly
```

Verify `[read-only]` in `--version`; that variant cannot operate the wizard.
For read-write, verify `[read-write]`. The two builds cannot both be installed.
Upgrade Homebrew installations with `brew upgrade` for the same formula.

## Updating

Run `brew update` and `brew upgrade orbit-mcp`, then restart your agent so it
uses the new version. If you copied Orbit's skills into Claude Code's skills
folder for an earlier version, ask the agent to replace them with the short
versions Orbit's `get_guide` tool returns, or delete them.

## Linux

Linux x86_64 installs from the release page, not Homebrew. It needs glibc 2.39
or newer; follow the Platforms section of the
[tap README](https://github.com/dialecticch/homebrew-orbit#platforms). Its
write tarball bundles Base Anvil and a pinned stock anvil, so Foundry is not
needed there.

Unpack the archive into a folder of its own and keep everything in it together.
Orbit updates itself in that folder, so your agent keeps pointing at the same
file; restart your agent afterwards. Orbit 0.1.15 and earlier update
`~/.orbit/bin` instead, whichever folder your agent uses: coming from one of
those, unpack the new release over your folder once by hand. A binary copied
on its own into a `bin` folder (such as `~/.local/bin`) keeps its docs and
skills in `../share/orbit-mcp` beside that folder.

## Other releases and release candidates

The Homebrew tap follows stable releases only, so `brew upgrade` stays on the
latest stable version. To run a release candidate or a different release,
download the desired variant and platform archive from the
[public releases](https://github.com/dialecticch/homebrew-orbit/releases),
verify it against that release's `SHA256SUMS`, and extract it into a dedicated
version directory. Use the extracted binary's absolute path, verify its
`--version`, and run its `init` command. A local test tap is not a supported
public installation path. Non-Homebrew installations can opt into a tagged
release with `orbit-mcp self-update --tag vX.Y.Z`; the updater preserves
the installed variant and works in the folder Orbit runs from. Read-only archives name the binary `orbit-mcp-readonly`.

## Registering the binary and choosing a surface

After installation, register the **verified binary path** with your MCP host
(Claude Code example: `claude mcp add --scope user orbit -- /absolute/path/to/orbit-mcp`).
Connect the host, call `health_check`, then `get_onboarding_status`, and choose
from the surfaces it offers: browser wizard or chat. On a remote host or VM,
the browser link may be unreachable from your device; you can switch to chat
and keep your setup progress. Orbit does not require a VM eligibility or
browser-locality questionnaire. The connected read-write MCP process serves
the authenticated loopback owner page; keep it connected and do not launch a
second server.

## The owner page link

For the wizard, run `orbit-mcp owner-url --wait` in your own terminal and open
the authenticated link locally. Keep bearer links out of chat and captured
logs. You may use a browser on a VM you control, or an existing private
connection to its configured loopback port. Whether the host is a VM does not
determine your ability to use that browser. Orbit does not create a public
listener or bypass platform permissions.
See [browser choice and private recovery](owner-browser-access.md).

For **CLI-only wizard use**, with no running MCP process, run
`orbit-mcp owner-serve` in your own terminal and leave it in the foreground.
Its startup output may include the authenticated link. Use the page while it
holds the process lock; do not run concurrent write CLI commands against the
same state. Chat setup through a connected MCP host does not require this
command or the owner portal.

## When an agent host blocks a step

If an agent host denies installation, startup, or link access, the agent must
report the particular blocked action and offer this user-controlled terminal
path. Changing release channels does not bypass that policy. A failed
`fork_readiness` probe reports simulation capability; inspect its reason and
the current setup blocker before installing Foundry or declaring setup ready.

## What a release archive contains

Release archives include `share/skills` and referenced docs. Homebrew places
these under its formula's shared data directory. The non-Homebrew updater
refreshes `share` in an unpacked archive's folder, or `../share/orbit-mcp`
relative to the binary directory of other installs, including on repeat
installs. Orbit serves its current guides itself (`get_guide`);
separately copied host skills should be replaced with the short versions it returns. Neither installer
silently edits a host's MCP configuration or copied skills.

## Full setup and rootfile checks

`orbit-mcp onboard` / `get_onboarding_status` is the procedure for a full
setup (Safe, module, keystore, operator, feeds, swappers, mandate). The
[onboarding skill](../skills/orbit-onboarding/SKILL.md) only tells a host agent
to do that. **Before adopting any rootfile**, run the
[verification skill](../skills/orbit-verify/SKILL.md). See
[CANONICAL.md](CANONICAL.md).

<details><summary>Reporting-only: hand-write the config instead of onboarding</summary>

`orbit-mcp onboard` is the front door. If you only want read-only reporting
against a machine that already exists and prefer to write the config by
hand, it is the ONE file the server reads (`~/.config/orbit/config.toml`):

```toml
[rpc_urls]
base = ["https://base-rpc.publicnode.com", "https://mainnet.base.org"]

[safes.base-usdc-yield]
chain = "base"
safe = "0xYourSafe"
module = "0xYourModule"
rootfile = "local:/path/to/rootfile.toml"
rootfile_pin = "0x…root from the rootfile header…"   # wrong-file guard
operator_address = "0xYourOperator"                  # an address, not key material
default_context = true
```
</details>
