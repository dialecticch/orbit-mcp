# Minimal compose-integrations slice

Copied from `MakinaHQ/makina-integrations` at the Kit's reviewed pin
`ff451e8668a8c935a1ab6daf2c0195e3a7467318` (same as
`crate::compose::REVIEWED_INTEGRATIONS_REF`).

Only the Morpho vault-v1 instruction and the four blueprints it
`path:`-includes, plus `token-lists/prod-token-list.json` so
`assets_present` and the pinned transpiler can emit a rootfile in
hermetic lib tests. Not a substitute for a full checkout — paid
onboarding against the live catalog still stages the public repo.

#282 adds `instructions/merkl.yaml` and `blueprints/merkl/harvest.yaml`,
byte for byte at the same pin, so the Merkl rewards-claim leaf composes in
lib tests (`writes::reward_claim`).
