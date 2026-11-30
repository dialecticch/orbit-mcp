# Canonical objects

This is the map for anyone (human or agent) changing onboarding. Skills and
comments are not a second map.

## Status the agent follows

`get_onboarding_status` (MCP) and `orbit-mcp onboard` (CLI) are the same
question: where is this setup, who acts, what is `next`. If you and that
object disagree, the object wins. Do not reconstruct the flow from a skill,
a transcript, or a stage table in markdown.

The 13-value `onboarding::Stage` enum and the 9-step `QuickSetupState` rail
are two implementations that have not been merged. Do not add a third. New
work reads and writes the status object the agent already calls; do not
teach a parallel sequence in prose.

## Two surfaces, one machine

- **Owner page** (`orbit-mcp owner-serve`) is the control panel. Onboarding is
  its first flow, not its only future job. Console actions call the same
  `#[tool]` methods as MCP.
- **Host-agent conversation** is the other front-end: the agent asks what
  the status says is owed. It is not a chat product inside Orbit.

No onboarding capability may exist in only one of those.

## Skills

A skill may name when to start and which tool to ask. It may not restate
procedure, stage order, funding amounts, or routes the binary already
returns. Owner-signable calldata is produced only by Orbit tools.

## Comments

`//` comments: at most two lines, only a constraint the code cannot show.
No history, no PR or session references. `///` is product surface: describe
current behavior, do not narrate how it used to fail.
