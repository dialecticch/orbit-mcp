import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { SafeText } from "./Address";

// SafeText must never print an address as raw text, even when the value is decorated (spaces, a name beside it) or not exactly an address.
const A = "0x" + "aB".repeat(20);
const addressCards = (html: string) => (html.match(/data-address=/g) ?? []).length;

describe("SafeText", () => {
  it("renders a plain name as text", () => {
    expect(renderToStaticMarkup(<SafeText value="Main Safe" />)).toBe("Main Safe");
  });
  it("renders an exact address through Address", () => {
    expect(addressCards(renderToStaticMarkup(<SafeText value={A} label="Safe" />))).toBe(1);
  });
  it("never lets a decorated address through as raw text", () => {
    for (const value of [` ${A} `, `Main (${A})`, `${A.toLowerCase()}\n`]) {
      const html = renderToStaticMarkup(<SafeText value={value} label="Safe" />);
      expect(addressCards(html), value).toBe(1);
      expect(html.replace(/<div class="wz-address"[\s\S]*?<\/div>/g, "").replace(/<span class="wz-address-inline"[\s\S]*?<\/code><\/span>/g, "")).not.toMatch(/0x[0-9a-fA-F]{40}/);
    }
  });
  it("keeps an address inside running text inline, not as a block card (rc.3 review 1, Minor 7)", () => {
    const html = renderToStaticMarkup(<SafeText value={`Main (${A})`} label="Safe" />);
    expect(html).not.toContain('<div class="wz-address"');
    expect(html).toMatch(/^Main \(<span class="wz-address-inline"[^>]*data-address="0x/);
    expect(html.endsWith(")")).toBe(true);
    // linked to the explorer when the chain is known (as WatchdogPanel passes it)
    expect(renderToStaticMarkup(<SafeText value={`Main (${A})`} label="Safe" chain={8453} />)).toContain("href=");
  });
});
