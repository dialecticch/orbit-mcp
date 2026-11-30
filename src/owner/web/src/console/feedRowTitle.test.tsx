import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { FeedRowTitle } from "./ModuleSettingsPanel";

// The Module settings feed list names a token by the symbol its contract reports; a symbol that is not Orbit's own
// sits beside the full address.
describe("a price feed's token row", () => {
  it("shows the full address beside the symbol", () => {
    const token = "0x" + "5".repeat(40);
    const html = renderToStaticMarkup(<details><FeedRowTitle label="USDC" token={token}/></details>);
    // The full address through the Address component, right under the
    // symbol (a summary cannot hold its copy button).
    expect(html).toContain("<summary>USDC</summary>");
    expect(html).toContain(`data-address="${token}"`);
    expect(renderToStaticMarkup(<details><FeedRowTitle label={undefined} token={token}/></details>)).toContain("<summary>Unnamed token</summary>");
  });
});
