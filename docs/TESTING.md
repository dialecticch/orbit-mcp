# Trying Orbit and reporting what you find

## Who this is for

Anyone trying Orbit, including a release candidate before it becomes stable.
You do not need a finance or engineering background. Orbit works through an
AI agent (for example Claude Code): you talk to the agent, and it sets up and
looks after a Safe for you, always asking before anything costs money or
needs the owners' approval.

Try things the way you naturally would, and tell us where it felt confusing,
slow or wrong. For how Orbit works, read the
[docs site](https://docs.orbit.dialectic.com/latest/start/for-people/).

## Install

You need a Mac with Apple Silicon and [Homebrew](https://brew.sh).

```sh
brew tap dialecticch/orbit
brew trust --formula dialecticch/orbit/orbit-mcp   # skip this line on older Homebrew without trust
brew install dialecticch/orbit/orbit-mcp
orbit-mcp --version
```

The last line prints a version number (the current stable version) and
`[read-write]`. Homebrew offers stable versions only. To try a release
candidate, continue at "Trying a release candidate" below.

## Install on Linux

Linux x86_64 installs from the release page rather than Homebrew. Follow the
Platforms section of the tap's README
(https://github.com/dialecticch/homebrew-orbit#platforms): check glibc, download
the tarball and `SHA256SUMS`, verify, unpack, and register the full path of
`orbit-mcp` with your agent. Everything Orbit needs to simulate is inside the
tarball.

## Upgrade

If you installed Orbit with Homebrew, you do not need to reinstall. `brew upgrade`
moves only between stable versions:

```sh
brew update
brew upgrade orbit-mcp
orbit-mcp --version
```

Then restart your agent (or reconnect Orbit in it), so it picks up the new
version. To move to a newer release candidate, repeat the steps under "Trying a
release candidate" with the new tag.

## Trying a release candidate

Release candidates are not on Homebrew; `brew upgrade` keeps you on the
latest stable version. Each one is listed, marked as a prerelease, on the
[public releases](https://github.com/dialecticch/homebrew-orbit/releases) page.
Download the one you want into a folder of its own:

```sh
TAG=v0.1.15-rc.1   # the release tag you want to try
mkdir -p ~/orbit-rc && cd ~/orbit-rc
curl -fLO "https://github.com/dialecticch/homebrew-orbit/releases/download/${TAG}/orbit-mcp-aarch64-apple-darwin.tar.xz"
curl -fLO "https://github.com/dialecticch/homebrew-orbit/releases/download/${TAG}/SHA256SUMS"
grep orbit-mcp-aarch64-apple-darwin.tar.xz SHA256SUMS | shasum -a 256 -c -
tar -xJf orbit-mcp-aarch64-apple-darwin.tar.xz
~/orbit-rc/orbit-mcp --version
```

Leave the unpacked files where they are; Orbit finds its documents beside
itself. Then point your agent at this copy and restart it:

```sh
claude mcp remove --scope user orbit
claude mcp add --scope user orbit -- ~/orbit-rc/orbit-mcp
```

To go back to the stable version, run these two commands and restart the
agent:

```sh
claude mcp remove --scope user orbit
claude mcp add --scope user orbit -- orbit-mcp
```

On a Homebrew install, use these steps for a release candidate, not
`orbit-mcp self-update`.

## Connect your agent

In Claude Code, register Orbit once:

```sh
claude mcp add --scope user orbit -- orbit-mcp
```

Orbit serves its guides through the connection, so there is nothing to copy.
If you copied Orbit's skills into Claude Code for an earlier version, ask the
agent: "Replace my copied Orbit skills with Orbit's stubs." It uses Orbit's
`get_guide` tool for that.

## First run

Start your agent and say:

> Set up Dialectic Orbit.

The agent checks that Orbit is working and then walks you through setup. It
asks whether you would like to use the owner portal (a page in your browser
on this computer) or stay in the chat. Either is fine, and you can switch later without losing your
progress.

If you prefer the terminal, `orbit-mcp onboard` shows where you are and what
comes next.

## Troubleshooting

**`brew install` stops making progress.** Homebrew 7.0.8 can hang while <!-- docs-lint: allow (Homebrew version, not Orbit's) -->
downloading in parallel. Orbit's download is fine. Stop it with Ctrl-C and run:

```sh
HOMEBREW_DOWNLOAD_CONCURRENCY=1 HOMEBREW_NO_AUTO_UPDATE=1 brew install dialecticch/orbit/orbit-mcp
```

For the reporting-only build, use `dialecticch/orbit/orbit-mcp-readonly` instead.

**Your agent says a tool is missing** (for example `get_guide` or a gas tool).
Reconnect Orbit in your agent, or restart it, so it loads the full list again.

## How to report

Open an issue in the source repository with the bug report form. Report
security problems privately, as SECURITY.md describes. A good report has:

- **What you did**, step by step, and what you expected to happen.
- **What happened instead**, with a screenshot.
- **Your version**: the output of `orbit-mcp --version`.

Never share keys, seed phrases, passwords, Safe owner keys, backup files, RPC
URLs, wallet addresses or the private link to your owner portal. Nobody on
the team will ask for them. If someone does, do not answer, and tell us.
