import { describe, expect, it } from "vitest";
import { chainKeyForId, safeAppsBase, safeQueueUrl } from "./safeApp";
import { safeAppQueueUrl } from "../console/PendingChangesPanel";

const SAFE = `0x${"A".repeat(40)}`;

describe("Safe app links (#214)", () => {
  it("links each Safe on its own network", () => {
    for (const [chain, id, prefix] of [
      ["base", 8453, "base"],
      ["mainnet", 1, "eth"],
      ["hyperevm", 999, "hyper-evm"],
    ] as const) {
      expect(safeQueueUrl(chain, SAFE)).toBe(`https://app.safe.global/transactions/queue?safe=${prefix}:${SAFE}`);
      expect(safeAppsBase(chain, SAFE)).toBe(`https://app.safe.global/apps/open?safe=${prefix}:${SAFE}`);
      expect(chainKeyForId(id)).toBe(chain);
      expect(safeAppQueueUrl(id, SAFE)).toBe(`https://app.safe.global/transactions/queue?safe=${prefix}:${SAFE}`);
    }
  });
  it("gives no link for a network it does not know, never another network's", () => {
    expect(safeQueueUrl("optimism", SAFE)).toBeNull();
    expect(safeAppQueueUrl(10, SAFE)).toBeNull();
    expect(safeQueueUrl(null, SAFE)).toBeNull();
    expect(safeQueueUrl("base", "0x123")).toBeNull();
  });
});
