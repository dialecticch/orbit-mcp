import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import { Working, goAheadLede } from "./Working";
import { corridorStageFor } from "./Wizard";
import type { Stage } from "./types";
// After funding, the page says the gas has arrived, shows the amount received and the owner, and offers Start Orbit setup.
const st = (id: string, kind = "pending") => ({ id, authority: "auto", status: { kind } }) as unknown as Stage;
it("after funding reads as the gas-arrived screen with the amount and the owner", () => {
  const owner = "0x" + "7".repeat(40);
  const html = renderToStaticMarkup(<Working stage={st("operator_ready")} stages={[]} chain="base" owners={[owner]} received="0.00073 ETH"/>);
  expect(html).toContain("Your agent’s wallet is funded.");
  expect(html).toContain("0.00073 ETH received");
  expect(html).toContain(owner);
  expect(html).not.toContain("Getting your wallet ready");
  expect(goAheadLede(st("operator_ready"), true, false)).toBeUndefined();
});
it("creation follows the owner's Start click by itself, never without it", () => {
  // The run only starts on its own once the user's Start click recorded consent (the corridor key); the stage itself
  // is eligible so the click on the gas-arrived screen also covers creating the wallet.
  expect(corridorStageFor(st("safe_deployed"))).toBe("safe_deployed");
  expect(corridorStageFor(st("operator_ready"))).toBeNull();
});
// While Orbit's last run is still being read, the screen is one state: its heading, which fades in only after a moment.
it("shows one state while the last run is being read", async () => {
  const { CHECKING_SETUP } = await import("./Working");
  const html = renderToStaticMarkup(<Working stage={st("safe_deployed")} stages={[]} chain="base" lede={CHECKING_SETUP}/>);
  expect(html).toContain("Checking your setup…");
  expect(html).toContain('<h2 class="wz-h wz-quiet-later" role="status">Checking your setup…</h2>');
  expect(html.match(/<h2/g)?.length).toBe(1);
});
// "Your agent's gas has arrived" never shows without a balance Orbit read.
it("never says the gas arrived when Orbit hasn't read any", () => {
  const html = renderToStaticMarkup(<Working stage={st("operator_ready")} stages={[]} chain="mainnet" received={null}/>);
  expect(html).not.toContain("Your agent’s wallet is funded.");
  expect(html).toContain("Checking your agent’s wallet.");
});
