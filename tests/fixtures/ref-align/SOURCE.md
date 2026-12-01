# Curator-signed manifests for the integrations-ref alignment proof

Byte-for-byte copies of the published, curator-signed manifests in
`dialecticch/dialectic-packages` (`packages/dialectic-<name>/manifest.json`).
Never hand-edited: each one verifies against the shipped `dialectic` curator pin.

| File | Version | Commit | integrations_ref |
| --- | --- | --- | --- |
| `basic-ops-subscribe-0.2.7.manifest.json` | 0.2.7 | `f0222bb` | `MakinaHQ/makina-test-integrations@3fccfefa7c8ea5fd028917536837c19777ecf874` |
| `erc20-transfers-0.1.2.manifest.json` | 0.1.2 | `f0222bb` | `MakinaHQ/makina-test-integrations@3fccfefa7c8ea5fd028917536837c19777ecf874` |
| `basic-ops-subscribe-0.2.8.manifest.json` | 0.2.8 | `fea25fe` | `MakinaHQ/makina-test-integrations@e0fd2f4721e13a22c2a393c6767d4ecec3c46549` |
| `erc20-transfers-0.1.3.manifest.json` | 0.1.3 | `fea25fe` | `MakinaHQ/makina-test-integrations@e0fd2f4721e13a22c2a393c6767d4ecec3c46549` |
| `gas-top-up-0.1.6.manifest.json` | 0.1.6 | `fea25fe` (same bytes at `f0222bb`) | `MakinaHQ/makina-test-integrations@e0fd2f4721e13a22c2a393c6767d4ecec3c46549` |

The 0.2.7, 0.1.2 and 0.1.6 files parse to the same JSON as the signed nightly
export of 2026-11-30.

```sh
for ref in f0222bb fea25fe; do
  for p in basic-ops-subscribe erc20-transfers gas-top-up; do
    gh api "repos/dialecticch/dialectic-packages/contents/packages/dialectic-$p/manifest.json?ref=$ref" \
      -H "Accept: application/vnd.github.raw" > "$p-$ref.json"
  done
done
```

Used by `tests/ref_align_root.rs` and `src/tools/ref_align_update_tests.rs`.
