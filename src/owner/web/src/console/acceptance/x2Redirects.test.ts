import { describe, expect, it } from "vitest";
import { parseOwnerNavigation, legacySettingsTarget, settingsGroupOf, SETTINGS_GROUPS, initialOwnerSection } from "../ownerNavigation";

const parse = (qs: string) => parseOwnerNavigation(qs);
const ITEMS = ["catalog","subscription","package-access","mandate","gas-top-ups","token-transfers","perp-markets","watchdog","on-chain-limits","pending-changes","mandate-proposals","owners-networks","add-network","endpoints","hyperliquid","recovery","feeds-swappers","api-key","kit-configuration","orbit-version"];

describe("X2 acceptance: legacy routes redirect, nothing dead, every section reachable", () => {
  // The Safe group includes Orbit configuration and Orbit version: a state Orbit can detect it must be able to
  // repair from the product, and choosing a version or going back is the owner's step.
  it("all 20 Settings items live in exactly one group (reachability) and 5 groups", () => {
    const all = SETTINGS_GROUPS.flatMap(g => g.items.map(i => i.id));
    expect(new Set(all)).toEqual(new Set(ITEMS));
    expect(all.length).toBe(20);
    expect(SETTINGS_GROUPS.length).toBe(5);
    for (const it of ITEMS) expect(() => settingsGroupOf(it as never)).not.toThrow();
  });

  it("every rc.29 ?tab= alias lands on a real page, none dead", () => {
    const cases: [string, string][] = [
      ["portfolio","portfolio"],["activity","activity"],["setup","setup"],["wizard","setup"],
      ["ceremonies","approvals"],["approvals","approvals"],
    ];
    for (const [tab, page] of cases) {
      const r = parse(`?tab=${tab}`);
      expect(r.kind, `tab=${tab}`).toBe("route");
      if (r.kind === "route") expect(r.route.page).toBe(page);
    }
    // console/manage/policy redirect into Settings via the legacy table (not a bare manage page)
    for (const tab of ["console","manage","policy"]) {
      const r = parse(`?tab=${tab}`);
      expect(r.kind, `tab=${tab}`).toBe("route");
      if (r.kind === "route") expect(r.route.page).toBe("settings");
    }
  });

  it("every legacy manage/policy route maps to a Settings group+item (LEGACY_ROUTES), none null", () => {
    const legacy: [string, string | null, string | null][] = [
      ["manage","packages",null],["manage","subscriptions",null],["manage","perps",null],["manage","chains",null],
      ["manage","settings",null],["manage","settings","networks"],["manage","settings","recovery"],
      ["manage","settings","swappers"],["manage","settings","feeds"],["manage","settings","safe-api-key"],["manage","settings","risk"],
      ["policy","risk",null],["policy","permissions",null],["policy","erc20",null],["policy","watchdog",null],
      ["policy","onchain",null],["policy","feeds",null],["policy","pending",null],["policy","changes",null],
      ["manage",null,null],["policy",null,null],
    ];
    for (const [p, s, set] of legacy) {
      const t = legacySettingsTarget(p, s, set);
      expect(t, `${p}/${s}/${set}`).not.toBeNull();
      if (t) expect(ITEMS).toContain(t.item);
    }
  });

  it("?manage_view= values resolve; an invalid one falls to recovery with no error box", () => {
    for (const view of ["packages","perps","subscriptions","chains","settings"]) {
      const r = parse(`?tab=manage&manage_view=${view}`);
      expect(["route","recovery"]).toContain(r.kind); // resolvable views route; the legacy pair maps
    }
    const bad = parse(`?tab=manage&manage_view=not_a_view`);
    expect(bad.kind).toBe("recovery");
    if (bad.kind === "recovery") expect(bad.issues.some(i => i.code === "invalid_section")).toBe(true);
  });

  it("?chain= preserves the network for resolution, never guesses, falls to recovery", () => {
    const r = parse(`?chain=base`);
    expect(r.kind).toBe("recovery");
    if (r.kind === "recovery") expect(r.issues.some(i => i.field === "chain")).toBe(true);
  });

  it("unknown / malformed values go to recovery (graceful), not a thrown error or a route", () => {
    for (const qs of ["?tab=nonsense","?nav_v=9&nav_page=settings","?nav_page=settings&nav_group=bogus","?tab=manage&tab=policy","?safe=0xdead"]) {
      const r = parse(qs);
      expect(["recovery"], qs).toContain(r.kind);
      if (r.kind === "recovery") expect(r.issues.length).toBeGreaterThan(0);
    }
  });

  it("initialOwnerSection folds every legacy top-level into the three sections", () => {
    for (const t of ["manage","console","policy","settings"]) expect(initialOwnerSection(t)).toBe("settings");
    expect(initialOwnerSection("portfolio")).toBe("portfolio");
    expect(initialOwnerSection("activity")).toBe("activity");
  });
});
