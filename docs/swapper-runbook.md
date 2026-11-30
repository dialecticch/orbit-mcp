# Owner runbook: registering a swapper

Swaps need TWO registrations, and they fail with distinct typed errors:

1. **Config mapping** — `[safes.<name>.swappers]` maps the quote adapter
   to an on-chain swapperId. Missing ⇒ `swapper_not_configured`, whose
   remedy is **derived from the module** (see below). Registering on-chain
   again will NOT fix this one.
2. **On-chain targets** — the Safe registers the router for that swapperId
   via `setSwapperTargets`. Unset or mismatched against the freshly quoted
   router ⇒ `swapper_not_registered`, which shows the registered vs quoted
   addresses and carries the paste-ready call (error-as-runbook, like the
   oracle-feed errors). Addresses are compared as parsed values — case never
   matters.

Any swapperId works as long as the config maps to the id the Safe actually
registered — if a router is already registered under some id, just map that
id instead of re-registering.

## The id is READ, not conventional

**There is no conventional id, and assuming one produces a duplicate.**
Measured 2026-08-02 on one operator's two Safes, same module: Kyber's
MetaAggregationRouterV2 is registered under swapperId **1 on mainnet** and
**0 on Base**. Two chains, one router, two ids.

So both the swap-time refusal and `verify_setup` now scan
`getSwapperTargets` over the id range plus every id config or a package
names, and the remedy follows what they find:

| the chain says | the remedy | transaction? |
|---|---|---|
| the quoted router is registered under id N | one config line: `<adapter> = N` | **none** — and none is offered |
| registered under no scanned id | `setSwapperTargets(<free id>, router, router)`, then the config line | yes, once |
| an id could not be read | the READ comes first, then register only if nothing is there | not until you have looked |

That last row is not defensive boilerplate. A remedy that suggests a
registration on the strength of a read that did not happen is how the same
router ends up under two ids, with config and chain divergent forever — and
Orbit's own remedy nearly did it: it printed `kyber = 2` against a Safe
that already had Kyber at id 1.

`verify_setup` also checks the LOCAL half per configured safe, so a fresh
machine cannot pass setup and then fail its first swap (a live finding,
where `mainnet_safe` did exactly that). The check's property is the
**router**, not the declared id: `kyber = 0` on Base satisfies a manifest
declaring id 1, because the module accepts any id whose targets match the
quoted router.

## What the two targets are

Verified against the makinaX module source (contract `MakinaXModule`, `_swapForSafe` / `_swap`):

1. The Safe transfers the input amount **to the module**.
2. The module `forceApprove`s the input token to **approvalTarget**.
3. The module calls **executionTarget** with the aggregator calldata — from
   the module's own context. **The module (not the Safe) is the swap
   executor**: output must land at the module, where `minOutputAmount` is
   enforced, the provider fee is skimmed, and the remainder is forwarded to
   the Safe.
4. Approval is reset to 0. In lockdown mode `maxSwapLossBps` applies.

For both supported aggregators the router is a single contract that both
pulls the approval and executes: **approvalTarget = executionTarget = the
router**.

## The call

From the Safe (Tx Builder → New Transaction → the module address):

```
function: setSwapperTargets(uint16 swapperId, address approvalTarget, address executionTarget)
```

| adapter | router | swapperId |
|---------|--------|-----------|
| kyber   | `0x6131B5fae19EA4f9D964eAc0408E4408b66337b5` (MetaAggregationRouterV2, same address on mainnet and Base) | **read it** — the error and `verify_setup` name the id this module has, or a free one if it has none |

Then map the adapter in the machine config, at **the id you registered**:

```toml
[safes.<name>.swappers]
kyber = 1
```

The old version of this table suggested `kyber = 2` as a
convention. That number was wrong on both of the operator's live Safes,
so it is gone: no table can know what a given module registered.

Routers change when aggregators deploy new versions. Orbit verifies the
registered targets against every fresh quote's router at build time and
refuses with the runbook error on mismatch — a stale registration can refuse
swaps, never misroute them.
