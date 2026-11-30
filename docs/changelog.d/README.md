# Changelog fragments

Each change that alters what an owner or agent sees adds one fragment here,
instead of editing `docs/BEHAVIOR-CHANGELOG.md`:

    docs/changelog.d/<release>/<issue>-<slug>.md

for example `docs/changelog.d/0.1.2-rc.3/158-package-trust.md`.

- The first line is a `### <Section>` heading, for example `### Gas` or
  `### Package trust`. Reuse a section name the changelog already has when
  one fits.
- The rest is the entries, in plain owner and agent words, as `- ` bullets.
  Issue numbers and `(unreleased)` are fine. Write links as they will read
  from `docs/BEHAVIOR-CHANGELOG.md`, where the text ends up.
- Nobody edits `docs/BEHAVIOR-CHANGELOG.md` directly between releases.

At release cut, the integrator runs `scripts/assemble-changelog.sh <release>`.
It groups the fragments by section in a stable order and prints the result;
it changes nothing. The integrator places that text under the dated release
heading in `docs/BEHAVIOR-CHANGELOG.md`, then deletes the fragments.

## Guides

A change that alters behaviour a guide describes names the guide lines it
affects, in its fragment (for example "Guides: orbit-billing, plan states").
At release, each guide in `skills/` is read against the release and its
`reviewed_against` line is set to that release; a guide not read keeps the
older release, so a stale guide is visible.
