# Testing Dialectic Orbit 0.1.12

## Who this is for

You were invited to try Orbit before it reaches a wider audience. You do not
need a finance or engineering background. Orbit works through an AI agent
(for example Claude Code): you talk to the agent, and it sets up and looks
after a Safe for you, always asking before anything costs money or needs the
owners' approval.

Please try things the way you naturally would, and tell us where it felt
confusing, slow or wrong. That is the most useful thing you can give us.

## Install

You need a Mac with Apple Silicon and [Homebrew](https://brew.sh).

```sh
brew tap dialecticch/orbit
brew trust --formula dialecticch/orbit/orbit-mcp   # skip this line on older Homebrew without trust
brew install dialecticch/orbit/orbit-mcp
orbit-mcp --version
```

The last line should print `0.1.1` (the current stable version) and `[read-write]`. <!-- docs-lint: allow (stable version while a release candidate is current) -->
If we sent you a release candidate to try, do not expect that version here:
continue at "Trying a release candidate" below.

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
latest stable version. When we ask you to try one, we send its tag (for
example `v0.1.12`). Download it into a folder of its own:

```sh
TAG=v0.1.12   # the tag we sent you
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

Do not
use `orbit-mcp self-update` for a release candidate on a Homebrew install: it
installs beside Homebrew's copy, and your agent keeps running the stable one.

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

## What to try

1. **Start with an empty Safe.** After setup, the agent asks you to add
   funds. If you are not sure how, tell it where your money is now: a
   wallet, an exchange, or not in crypto yet. It should walk you through it
   in plain steps, suggest a small test transfer first, and never ask for a
   login or a key. The address it shows should come only from Orbit.
2. **The five next moves.** Once the money arrives, the agent offers five
   choices: Build your portfolio (marked recommended), make a trade, set up
   a new chain, view the owner portal, and subscribe. It should start none of
   them until you pick one.
3. **Build your portfolio.** Pick it. The agent asks about your goals, how
   long you plan to invest and how much risk feels comfortable, then
   suggests a split. Does it feel sensible? Is the tone calm? If it mentions
   a package you do not have yet, it should say what it costs in plain
   words.
4. **Plain wording in the owner portal.** Open Pending changes for a package
   that uses prices. Each row should name the asset in words (for example
   "Price for Apple Inc."), not a long code. Something that is not set up
   yet should read "Not configured".
5. **No connection.** Open the portfolio in the owner portal (ask the agent
   to "view the owner portal"). Turn your internet off for a moment and
   refresh the page. The owner portal runs on your computer, so it still
   loads: you should see your last saved balances with a short, plain note
   that the network could not be reached, and no technical addresses. Turn
   the internet back on afterwards; the agent needs it to answer you.
6. **Withdrawals that take time.** Some investments pay out a few days after
   you ask. The portfolio should say so in plain words, and tell you when the
   money is ready to collect.

## What is not in yet

- **Tokenized Stocks package: coming soon.** It arrives once it has been
  signed and checked. Until then you will not see it in the list of packages.

## Known issues (fixed in a later update)

We already know about these, so there is no need to report them:

1. **Collecting a withdrawal can wait on your own hourly limit.** Money from
   a withdrawal you requested earlier can be held back by your "actions per
   hour" limit, even if the agent says limits do not affect collecting.
2. **Approving a stock package covers all of its stocks.** When you approve
   a stock package, your approval covers every stock in that package,
   not only the one you asked about.
3. **The agent may mention a "Ceremonies" tab.** There is no such tab. In
   the owner portal, look under Settings, then Approvals, then Mandate
   proposals.
4. **The agent sometimes shows transaction IDs or block numbers.** You can
   ignore them.
5. **The agent may say a stock has no price feed when it does.**
6. **A swap back into USDC can wait for your hourly limit.** On a Safe that
   counts value in US dollars, a swap into USDC is not treated as an exit, so
   it can wait for your "actions per hour" limit, and it also waits while
   actions are paused. This is how it works for now.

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

Open an issue in the source repository. Report security problems privately,
as SECURITY.md describes. A good report has:

- **What you did**, step by step, and what you expected to happen.
- **What happened instead**, with a screenshot.
- **Your version**: the output of `orbit-mcp --version`.

Never share keys, seed phrases, passwords, Safe owner keys, backup files or
the private link to your owner portal. Nobody on the team will ask for them.
If someone does, do not answer, and tell us.
