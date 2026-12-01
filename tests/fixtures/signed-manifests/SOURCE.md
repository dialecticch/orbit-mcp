# Curator-signed manifests — vendored fixtures

**Source:** the PUBLISHED catalog — the Dialectic feed's `/v1/catalog`
(`packages::catalog::default_catalog_url()`), read with an access key, which is
what subscribers actually receive.
**Vendored:** 2026-08-14 (re-pointed to the published source 2026-08-25);
re-vendored 2026-12-01 from a read-only Curator export of the published
catalog taken 2026-11-30, each file's sha256 checked against the catalog's
`manifest_sha256` for its `latest` version:

| package | version | sha256 |
|---|---|---|
| dialectic/borrow | 0.11.10 | `0a9f3bfc1addddc7739d8c796cc08643adf2bc9c971fbfd6d936d904988fae63` |
| dialectic/btc-yield | 0.10.1 | `17212892685112ec9341708c897bbcd8383ff189f5fe8d68e8e644f679ede3d8` |
| dialectic/eth-yield | 0.10.0 | `fe81afe4b6066b2f10db0b61370e1630074b55dff1e035841a676946b2eb6d36` |
| dialectic/starter-kit | 0.10.1 | `c0bbeaccd6715352cff2c82f6682a7bfab3836e16e8342098ba9d272a261a630` |
| dialectic/usd-yield | 0.12.1 | `4889a2ea09aaf37e5fd4ef8fb0cc44b1fea93c195e4ea257df0aa3497a3ab1d1` |

Each `<p>.sig.json` is derived from its manifest, never edited by hand:
`{"domain": "makina-package-manifest/3/manifest", "signer": <curator.pubkey,
lowercase>, "signature": <verification.manifest_sig>}`, two-space indented with
a trailing newline.

```sh
# Re-vendor from the PUBLISHED catalog — resolve each package's manifest_url
# against the catalog's own location, never the packaging tool's repo tree. Staged bytes are
# not what any Kit reads. KEY is your stored Dialectic access key.
CAT=https://feed.dialectic.com/v1/catalog
curl -fsSL -H "Authorization: Bearer $KEY" "$CAT" > /tmp/catalog.json
for p in dialectic-borrow dialectic-btc-yield dialectic-eth-yield \
         dialectic-starter-kit dialectic-usd-yield; do
  id="${p/-//}"                       # dialectic-borrow -> dialectic/borrow
  # Prints the resolved URL, then "same" when it is on the catalog's own
  # origin (scheme, host, port; no userinfo) and "other" otherwise.
  read -r url origin < <(python3 - "$id" "$CAT" <<'EOF'
import json,sys,urllib.parse
c=json.load(open("/tmp/catalog.json"))
e=next(x for x in c["packages"] if x["package_id"]==sys.argv[1])
u=next(v["manifest_url"] for v in e["versions"] if v["version"]==e["latest"])
r=urllib.parse.urljoin(sys.argv[2], u)
def origin(x):
    p=urllib.parse.urlsplit(x)
    if p.username or p.password: return None
    return (p.scheme, (p.hostname or "").rstrip("."), p.port or {"https":443,"http":80}.get(p.scheme))
same = origin(r) is not None and origin(r) == origin(sys.argv[2]) and origin(r)[0] == "https"
print(r, "same" if same else "other")
EOF
)
  # The key goes only to the catalog's own origin (R74): a manifest hosted
  # anywhere else is fetched without it.
  if [ "$origin" = same ]; then
    curl -fsSL -H "Authorization: Bearer $KEY" "$url" > "$p.manifest.json"
  else
    curl -fsSL "$url" > "$p.manifest.json"
  fi
done
```

> **Do NOT re-vendor from dpkg's `origin/main` to clear a red.** That is a
> STAGING area — #192's own commit body says *"NOTHING IS PUBLISHED BY THIS
> COMMIT"*. During the 2026-08 curator-key rotation those staged bytes were
> signed under a key `BUILTIN_CURATOR_PINS` did not trust yet, so vendoring
> them would have shipped fixtures the shipped default rejected.

## Why vendored rather than fetched

The alternative was pulling from Dialectic's package source at a pinned commit. It was
rejected for one decisive reason and two supporting ones:

1. **CI has no credentials for the CLOSED repo.** A test fetching
   the package source would be skipped on every CI run — permanently green,
   checking nothing, in exactly the environment people read the green in.
   (That objection does **not** apply to the PUBLISHED catalog, which is public
   and needs no credentials — which is why layer 2 now fetches it. The bytes
   stay vendored for reasons 2 and 3.)
2. The tampering test needs **fixed bytes** to be meaningful.
3. dpkg's manifests are settled at schema 4 and merged, so the moving-target
   cost is much lower than when the work was scoped.

## Going stale is LOUD, and here is the mechanism

A vendored copy with nothing watching it is the same defect in a new costume, so
these get the two-layer treatment `docs/package-manifest-schema.md` already uses:

- **Layer 1 — everywhere, offline.** The bytes verify through the real
  `verify_manifest` path under the production curator key, tampering
  `min_tier` must break signature recovery, and `l1_hygiene` must be clean.
  Runs in CI with no network and no sibling checkout.
- **Layer 2 — nightly, over the network.** The vendored bytes are compared
  against the **PUBLISHED** manifest each catalog entry's `manifest_url`
  resolves to, as it is NOW.

**The population is the whole design.** Layer 2 used to compare against dpkg's
`origin/main` through a sibling checkout — a staging area no subscriber reads,
and one that is absent in CI, so the check returned early and reported success
without comparing anything. The 2026-08 key rotation made that visible: staging
re-signed, the test went red, and **nothing a subscriber could fetch had
changed.** Drift matters against what subscribers RECEIVE.

It is `#[ignore]`d and runs in `nightly-acceptance` because it needs the
network. That is more coverage than before, not less: the sibling-checkout
version never ran in CI at all.

**When it fails:** re-vendor with the command above, update the date, and commit
the new bytes. If the failure is a KEY ROTATION, the re-vendor and the
`BUILTIN_CURATOR_PINS` flip belong in the SAME release — otherwise the Kit ships
fixtures its own pin rejects. If the catalog could not be REACHED, that is a
could-not-measure and not a drift verdict; check the host answers first.

## What these prove

All five verify under the production key the shipped default pins
(`BUILTIN_CURATOR_PINS`, `0xb9ff46b9f0060fb8d6f8d1eae15cdc4560f35175`) — no dev
key, no injected `manifest_sig`. Note the signing domain is
`makina-package-manifest/3/manifest` on **schema 4 and 5** documents
(starter-kit is schema 5): the domain is a frozen protocol identifier and
deliberately does not track `schema_version`.
These bytes are the field evidence that the ruling holds.
