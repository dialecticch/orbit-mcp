import { describe, expect, it } from "vitest";
import { UNCHECKED_LATER, setupStop } from "./envelope";

// A closed module factory refused setup with `stopped_code: null`; every typed refusal puts one plain sentence and one next step on the page.
describe("a setup run that stopped short", () => {
  it("says what is wrong in plain words for a closed module factory", () => {
    const stop = setupStop({ stopped: "permissionless module deployment is disabled …", stopped_code: "module_deployment_disabled" } as never, "Ethereum");
    expect(stop?.sentence).toBe("New wallets can’t be set up on Ethereum right now. Nothing was created and nothing was spent.");
    expect(stop?.note).toBe("Try again later. Your agent can see the details.");
    expect(stop?.sentence).not.toMatch(/factory|freeDeployment|RPC|0x/);
  });

  it("never lets another refusal pass silently, and leaves waits alone", () => {
    // No "sent twice" reassurance where nothing was sent.
    const stopped = setupStop({ stopped: "x", stopped_code: "setup_stopped" } as never, "Base");
    expect(stopped?.sentence).toBe("Setup stopped before finishing. Your agent can see why.");
    expect(stopped?.note).toBe("Try again once it’s sorted out.");
    expect(setupStop({ stopped: "waiting for owners", stopped_code: null } as never, "Base")).toBeNull();
    expect(setupStop({ stopped: "x", stopped_code: "rate_limited" } as never, "Base")).toBeNull(); // the proposer card owns service faults
  });

  // The setup check couldn't run. The words follow the run record: "nothing more was sent" once the run created something, and Try again only when Orbit says retrying can help.
  it("says plainly when Orbit couldn't check the setup; Try again only when Orbit says it can help", () => {
    const stop = setupStop({ stopped: "simulation unavailable: timed out waiting for node to spawn", stopped_code: "module_creation_unverified", reached: "operator_ready", corridor: { generated: { ok: false, code: "module_creation_unverified", retry: true } } } as never, "Base");
    expect(stop?.code).toBe("module_creation_unverified");
    expect(stop?.sentence).toBe("Orbit couldn’t check your setup safely just now, so nothing was prepared and nothing was sent.");
    expect(stop?.note).toBe("Try again in a moment.");
    expect(stop?.retry).toBe(true);
    expect(`${stop?.sentence} ${stop?.note}`).not.toMatch(/simulat|fork|node|module|Nothing for you to do/i);
  });
  it("after the wallet was created, says nothing more was sent", () => {
    const stop = setupStop({ stopped: "x", stopped_code: "module_creation_unverified", reached: "safe_deployed", corridor: { generated: { ok: false, code: "module_creation_unverified", retry: true } } } as never, "Base");
    expect(stop?.sentence).toBe("Orbit couldn’t check your setup safely just now, so it wasn’t prepared. Your wallet is kept, and nothing more was sent.");
    expect(stop?.sentence).not.toContain("nothing was sent");
  });
  it("a cause that lasts (retry false or unknown) gets the plain next step, not Try again", () => {
    for (const report of [
      { stopped: "x", stopped_code: "module_creation_unverified", corridor: { generated: { ok: false, code: "module_creation_unverified", retry: false } } },
      { stopped: "x", stopped_code: "module_creation_unverified" },
    ]) {
      const stop = setupStop(report as never, "Base");
      expect(stop?.retry).toBe(false);
      // The user's own next step, never "ask your agent".
      expect(stop?.note).toBe(UNCHECKED_LATER);
      expect(stop?.note).not.toMatch(/agent/i);
    }
  });
  // After a reload the last-run record carries the retry with the code.
  it("a reloaded stop keeps Try again when the saved record says retrying helps", () => {
    const saved = setupStop({ stopped: "x", stopped_code: "module_creation_unverified", reached: "operator_ready", retry: true } as never, "Base");
    expect(saved?.retry).toBe(true);
    expect(saved?.note).toBe("Try again in a moment.");
    expect(setupStop({ stopped: "x", stopped_code: "module_creation_unverified", retry: false } as never, "Base")?.retry).toBe(false);
  });
  it("the reloaded stop passes the saved retry", async () => {
    const fs = await import("node:fs");
    expect(fs.readFileSync(new URL("./Wizard.tsx", import.meta.url), "utf8")).toContain("reached: lastRun.reached, retry: lastRun.retry");
  });
  it("the stop card offers Check again, not Try again, when retrying can't help", async () => {
    const fs = await import("node:fs");
    expect(fs.readFileSync(new URL("./Wizard.tsx", import.meta.url), "utf8")).toContain('primary={shownStop.retry===false?{label:"Check again",onClick:recheck}:{label:"Try again"');
  });
});
