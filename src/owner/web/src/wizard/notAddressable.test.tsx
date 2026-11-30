import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import { Outcome } from "./Wizard";
// With no connection for the network, the rail says so (not_addressable) instead of "keeps checking" forever. The page
// shows Orbit's sentence and keeps the user here; the connection is set up in place.
it("shows Orbit's sentence and no trip to Settings", () => {
  const why = "Orbit has no network connection set for Ethereum yet, so it cannot check it. Choose how Orbit connects to Ethereum, then continue.";
  const html = renderToStaticMarkup(<Outcome env={{ outcome: "not_addressable", chain: "mainnet", why, actor: "user" } as never} onRetry={() => {}}/>);
  expect(html).toContain(why);
  expect(html).not.toContain("Open Settings");
  expect(html).not.toContain("keeps checking");
});
it("never shows a technical reason as the sentence", () => {
  const html = renderToStaticMarkup(<Outcome env={{ outcome: "not_addressable", chain: "mainnet", why: "provider missing: rpc_urls.mainnet", actor: "kit" } as never} onRetry={() => {}}/>);
  expect(html).not.toContain("rpc_urls");
  expect(html).toContain("Choose how Orbit connects");
});
