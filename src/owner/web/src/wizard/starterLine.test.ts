// The Starter package also claims Merkl rewards; its one-liner says so.
import { expect, it } from "vitest";
import { setupPackageLine } from "./PackageSelection";
it("the Starter package line includes claiming rewards", () => {
  expect(setupPackageLine("dialectic/orbit-free")).toBe("USD, ETH, BTC and tokenized stock vaults, with price feeds for the main tokens, and claiming rewards.");
});
