import { expect, it } from "vitest";
import { protectionOpensSetup } from "./setupDone";
// When the guardian has run out, "Open protection" goes to the wallet whose protection step is open (the top-up with its
// amounts), and Settings shows it off, with the same way there.
const scope = { safe: "base-safe", chain: "base", chainId: 8453, address: "0x" + "1".repeat(40) };
const p = { machine: "base-safe", chain: "base", safe_address: scope.address, execution_confirmed: true, local_root_active: true };
const drained = { safe: "base-safe", batch_prerequisites: p, protection: { ready: false, status: "needs_funding", chain: "base" } } as never;
const on = { safe: "base-safe", batch_prerequisites: p, protection: { ready: true, chain: "base" } } as never;
it("opens the protection step when the wallet's protection is off", () => {
  expect(protectionOpensSetup([drained], [scope], scope)).toBe(true);
  expect(protectionOpensSetup([on], [scope], scope)).toBe(false);
  expect(protectionOpensSetup(null, [scope], scope)).toBe(false);
});
