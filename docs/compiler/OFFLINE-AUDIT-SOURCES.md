# Offline source union audit

`audit_package` accepts optional `staged_sources` for Studio and other offline compiler callers. It still obtains the manifest through the normal catalog signature and independently configured curator-pin gate. This option does not accept an unsigned manifest or change trust pins.

Example CLI (the structured value is one JSON argument):

```sh
orbit-mcp audit_package --package_id dialectic/hyperliquid-perps --staged_sources '[{"source":"MakinaHQ/makina-integrations","revision":"ff451e8668a8c935a1ab6daf2c0195e3a7467318","directory":"/staged/default"},{"source":"Meph1587/hypercore-integrations","revision":"b8a2b679b02438a0a151d63a5636fa99e83df500","directory":"/staged/hypercore"}]'
```

The same value is an array in the MCP `tools/call` arguments. Each directory is a separate Git checkout with all commit/tree/blob objects available locally. An independently checksum-pinned Git bundle restored into a checkout works; a plain archive without Git objects does not prove a commit. Set each checkout's `origin` to its exact `https://github.com/owner/repo` URL. Git must be installed. No fetch is performed; lazy object fetching is disabled.

The reviewed default source is mandatory. The selected signed manifest's `metadata.integrations_ref` must appear with the identical source and full commit. For Basic Ops, supply `MakinaHQ/makina-test-integrations@ca1d38356b1ea6e8cd964315244e08b207cf54d7`. Unrelated sources need not be supplied. Duplicate sources, wrong HEAD/origin, unallowlisted repositories, missing compiler assets, symlinks/submodules, and namespace collisions refuse explicitly. The compiler snapshots the committed blobs rather than reading mutable working files, then applies the same union and renderer/transpiler as composition. Separate source identities remain in the result; the temporary union never claims to be one repository.

A successful invocation adds:

```json
{
  "offline_composability": {
    "sources": {"owner/repo": "exact commit"},
    "sections_expected": 1,
    "sections_transpiled": 1,
    "passed": true,
    "sections": [{"chain_id": "999", "passed": true}],
    "scope": "local dry compilation; no claim of fork operability or live-chain execution"
  }
}
```

Require `passed: true` and the expected nonempty section count for compiler activation. The rest of the audit remains independent: absent RPC/feed/machine-fit evidence is not upgraded to verified by dry compilation. A compile failure returns `passed: false` plus normal layer findings, even when ordinary advisory audit policy would not block installation. Content-only manifests can correctly have zero sections. Omitting `staged_sources` preserves the existing explicit `[compose]` behavior and possible unverified composability; an activation caller should always pass it.

Acceptance test: `offline_audit_real_sources_acceptance` is explicitly ignored in ordinary unit runs because it requires independently staged public commits and a locally signed fixture catalog. Set `ORBIT_OFFLINE_AUDIT_INPUT` to JSON containing `catalog`, `curator_pin`, and `staged_sources`, plus `ORBIT_OFFLINE_AUDIT_OUTPUT` to the evidence path, then run `cargo test --lib offline_audit_real_sources_acceptance -- --ignored`. Its Hyperliquid and Basic fixtures prove the real `audit_package` signature gate and dry compilation path; they do not constitute production publisher signatures or on-chain operability.
