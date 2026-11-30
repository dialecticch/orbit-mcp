# Curator-signed manifests — vendored fixtures

**Source:** the PUBLISHED catalog — the Dialectic feed's `/v1/catalog`
(`packages::catalog::default_catalog_url()`), read with an access key, which is
what subscribers actually receive.
**Vendored:** 2026-08-14 (bytes unchanged since; re-pointed to the published
source 2026-08-25)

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
> signed under `0xb9ff46b9…`, a key this Kit's `BUILTIN_CURATOR_PINS` does not
> trust yet, so vendoring them would ship fixtures the shipped default rejects.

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

All five verify under the production key `0x7721a889635Da3A720Af469E64170e5638005AE0`
— no dev key, no injected `manifest_sig`. Note the signing domain is
`makina-package-manifest/3/manifest` on **schema 4** documents: the domain is a
frozen protocol identifier and deliberately does not track `schema_version`.
These bytes are the field evidence that the ruling holds.
