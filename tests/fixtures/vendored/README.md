# Vendored manifests

REAL published manifests, copied verbatim from Dialectic's catalog source
at `packages/dialectic/<pkg>/0.6.1/manifest.json` on 2026-08-06 — vendored, not
fetched, so the acceptance gate is deterministic and decoupled from curator
publishes and from in-flight `integrations_ref` work.

- `dialectic-eth-yield-0.6.1` — the POSITIVE path (mainnet, 3 morpho-vault
  positions).
- `dialectic-usd-yield-0.6.1` — the deliberate NEGATIVE case: it carries the
  E1 defect (declares Base while referencing a Morpho lens address with no
  code on chain 8453, across all eight published versions), so its Base
  composition refuses BY DESIGN. At v0.6.1 no published manifest composes
  positively on Base — that gap is on the publishing side.

Residual risk, stated: a vendored manifest can drift from what curators
actually publish. The publish gate covers that side; this fixture covers
determinism on this side.

Integrations pin for the e2e: MakinaHQ/makina-integrations @ 43c2f4ea8606
(main, 2026-08-05) — staged by `scripts/stage-integrations.sh`.
