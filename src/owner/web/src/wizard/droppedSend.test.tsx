import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { hasUnconfirmedRequest, confirmingCopy } from "./Wizard";

// A broadcast that never mined and fell out of the mempool does not leave the page on "Do not send it again".
const unconfirmed = { stopped_state: "safe_deployed", broadcast: { step: "safe_deployed", state: "unconfirmed" as const, tx_hash: "0x" + "ab".repeat(32) } };

describe("a transaction that is still confirming, or was dropped", () => {
  it("stops waiting once Orbit proves the send was dropped, and allows a safe retry", () => {
    expect(hasUnconfirmedRequest(unconfirmed, "safe_deployed")).toBe(true);
    expect(hasUnconfirmedRequest({ ...unconfirmed, send_dropped: false }, "safe_deployed")).toBe(true);
    expect(hasUnconfirmedRequest({ ...unconfirmed, send_dropped: null }, "safe_deployed")).toBe(true);
    expect(hasUnconfirmedRequest({ ...unconfirmed, send_dropped: true }, "safe_deployed")).toBe(false);
    // One node's view: honest, never "never went through".
    expect(confirmingCopy("gone")).toBe("We can’t see this transaction on the network anymore. It’s safe to try again: Orbit checks the chain first and won’t do anything twice.");
    expect(confirmingCopy("replaced")).toBe("Another transaction from Orbit’s account took this one’s place, so this one won’t go through. Continue setup: Orbit checks the chain first and won’t do anything twice.");
    for (const c of [confirmingCopy("gone"), confirmingCopy("replaced")]) { expect(c).not.toMatch(/never went through|nothing changed/); }
  });

  it("waits plainly while it cannot be decided", () => {
    expect(confirmingCopy("waiting")).toBe("Waiting for the network to confirm your transaction. Do not send it again.");
    expect(confirmingCopy("waiting")).not.toMatch(/block explorer|agent wallet/);
  });

  it("is what the setup page shows, and Check status re-reads the send", () => {
    const wizard = readFileSync(fileURLToPath(new URL("./Wizard.tsx", import.meta.url)), "utf8");
    expect(wizard).not.toMatch(/>Waiting for the network to confirm your transaction\. Do not send it again\.</);
    expect(wizard).toMatch(/if \(!runError && !awaitingConfirmation\) \{ recheck\(\); return; \}/);
    // A failed check while confirming stays a wait.
    expect(wizard).toMatch(/if \(awaitingConfirmation && !runError\) setConfirmCheckFailed\(true\);\s*else setRunError/);
    expect(wizard).toContain("The check couldn’t finish. Your transaction is still being confirmed; check again in a moment.");
  });
});
