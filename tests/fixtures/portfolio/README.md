# Morpho accounting fixtures

Offline compilation of signed Borrow 0.11.0 (manifest file SHA256 `dbdc964f753a1b35672e1e1ea5a6c92bed80592401f6a01df83c48b036f0c33d`) with integrations `85b2699dd387c863279b37ace75e96d65691523c` and transpiler `77c13183bbf227231578816aa27db2662de707bc`. Base cbETH/USDC77% collateral/debt pair, no transactions. These are synthetic subjects, not live Safe acceptance.

- `morpho-borrow.toml`: subject `0x1111111111111111111111111111111111111111`, root `0x2429103c7c2705b225813eb46e56e03d84856345d8a88659be32d593641e9989`.
- `morpho-borrow-collision.toml`: subject `0x0000000000000000000000000000000000000001`, root `0xd0742ec785b17e9c00fb36781bf8e95082e9274e1b3b8c0329c9c5b8a089b61c`. The compiler deduplicates this address word with integer tuple index1. It is a valid semantic-routing regression case.

Reviewed source files: `instructions/morpho-market-collateral.yaml` SHA256 `fa114043bb52c721f025ccd43d0036156852af82fab5307e54c5c2d3dc90d3b1`; `instructions/morpho-market-debt.yaml` SHA256 `59019dda6423969a3cb1397784850324ccbbbfcc06f322a974847f1b2b979035`; `blueprints/morpho/account.yaml` SHA256 `55e8335288364dcf3894fb11e873c605eb7a8da6cb54185494b8debf198b1c47`.

The decoder validates full command semantics and committed state independently of labels/position IDs. Runtime also requires matching on-chain root, complete pair, measured Safe, same accounting block, market-param hash and affected-token match. Source85b debt quantity is not a current repayment quote; the UI receives no inferred debt token quantity.
