import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { FeedRowTitle, ageWords, feedSymbol } from "./ModuleSettingsPanel";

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
    expect(renderToStaticMarkup(<details><FeedRowTitle label={undefined} token={token}/></details>)).toContain("<summary>Token without a name</summary>");
  });
  it("prefers Orbit's own symbol read, matched without case", () => {
    const token = "0x" + "a".repeat(40);
    expect(feedSymbol({ feed_symbols: { [token.toUpperCase().replace("0X", "0x")]: "WETH" } }, token)).toBe("WETH");
    expect(feedSymbol({ feed_symbols: { [token]: null } }, token)).toBeUndefined();
    expect(feedSymbol({ feed_symbols: { [token]: " " } }, token)).toBeUndefined();
    expect(feedSymbol({}, token)).toBeUndefined();
    expect(feedSymbol(null, token)).toBeUndefined();
  });
  it("says a price's allowed age in words", () => {
    expect(ageWords(3600)).toBe("Price must be newer than 1 hour");
    expect(ageWords(7200)).toBe("Price must be newer than 2 hours");
    expect(ageWords(86400)).toBe("Price must be newer than 1 day");
    expect(ageWords(120)).toBe("Price must be newer than 2 minutes");
    expect(ageWords(90)).toBe("Price must be newer than 90 seconds");
    expect(ageWords("3600")).toBe("Price must be newer than 1 hour");
    for (const v of [undefined, null, "", 0, "abc"]) expect(ageWords(v)).toBe("Price age limit unknown");
  });
});
