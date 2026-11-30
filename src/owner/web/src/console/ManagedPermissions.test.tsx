import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { ActiveTransferRows } from "./Erc20PermissionsPanel";
import { marketComposition, PerpActionRows, type PerpStatus } from "./PerpPermissionsPanel";
import { OwnerPermissionUpdate } from "./OwnerPermissionUpdate";
import type { AllowlistStatus } from "../wizard/Erc20Allowlist";

const perp: PerpStatus = {
  chain: "hyperevm", package_installed: true, can_review: true, unsupported_market_positions: [],
  markets: [{ position_id: "11", label: "Market A", asset: 53 }, { position_id: "12", label: "Market B", asset: 78 }],
  active: { status: "verified", market_position_ids: ["11"], actions: [{ name: "hyperliquid.close_position.A", action: "close_position", label: "Market A", group: "trade", position_id: "11" }] },
};
describe("managed permissions", () => {
  it("adds only new selected markets and removes only deselected market positions", () => {
    expect(marketComposition(perp, ["12"])).toEqual({ add_packages: [{ package_id: "dialectic/hyperliquid-perps", position_ids: ["12"] }], remove_position_ids: ["11"], exclusion_reasons: { "11": "Owner requested market removal in Manage" }, keep_existing: true });
    expect(marketComposition(perp, ["11", "12"]).add_packages[0].position_ids).toEqual(["12"]);
    expect(marketComposition(perp, []).remove_position_ids).toEqual(["11"]);
  });
  it("permits removing or preserving formerly active markets but never inventing a new market", () => {
    const old = { ...perp, active: { ...perp.active, market_position_ids: ["retired"] } };
    expect(marketComposition(old, []).remove_position_ids).toEqual(["retired"]);
    expect(marketComposition(old, ["retired"]).add_packages[0].position_ids).toEqual([]);
    expect(() => marketComposition(perp, ["made-up"])).toThrow();
    expect(() => marketComposition({ ...perp, can_review: false }, [])).toThrow();
  });
  it("does not render available catalog markets as active actions", () => {
    const html = renderToStaticMarkup(<PerpActionRows status={perp} />);
    expect(html).toContain("Market A"); expect(html).not.toContain("Market B");
    expect(html).toContain("Not enabled");
    expect(renderToStaticMarkup(<PerpActionRows status={{ ...perp, active: { ...perp.active, status: "unknown" } }} />)).not.toContain("Market A");
  });
  it("pending and rejected ERC20 drafts never replace the active rows", () => {
    const status: AllowlistStatus = { chain: "base", confirmed: true, draft: { revision: "new", skipped: false, entries: [{ token_address: "DRAFT_TOKEN", recipient: "DRAFT_RECIPIENT" }] }, active: { status: "permission_available", permissions: [{ token_address: "ACTIVE_TOKEN", recipient: "ACTIVE_RECIPIENT" }] }, diff: { added: [], removed: [] } };
    for (const confirmed of [false, true]) {
      const html = renderToStaticMarkup(<ActiveTransferRows status={{ ...status, confirmed }} />);
      expect(html).toContain("ACTIVE_RECIPIENT"); expect(html).not.toContain("DRAFT_RECIPIENT");
    }
    const activated = { ...status, active: { status: "permission_available", permissions: status.draft.entries } };
    const html = renderToStaticMarkup(<ActiveTransferRows status={activated} />);
    expect(html).toContain("DRAFT_RECIPIENT"); expect(html).not.toContain("ACTIVE_RECIPIENT");
  });
  it("offers owner execution recovery even after reload without an in-memory batch", () => {
    const html = renderToStaticMarkup(<OwnerPermissionUpdate safe="test" composition={{}} enabled={false} onActivated={async () => {}} />);
    expect(html).toContain("Check owner execution"); expect(html).not.toContain("Download owner batch");
  });
});
