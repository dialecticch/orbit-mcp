import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { renderToStaticMarkup } from "react-dom/server";

// No jsdom: `renderToStaticMarkup` needs no DOM, but `api.ts` reads `location.search` at module load, so the stand-in must exist
// before the import graph is pulled in; hence the dynamic imports (static ones are hoisted above this assignment).
// @ts-expect-error a minimal stand-in for the two fields this graph reads
globalThis.location = { href: "http://localhost/", search: "", reload: () => {} };

const { DegradedSign } = await import("./components/DegradedSign");
const { PAGE_SUBTITLE, PAGE_TITLE } = await import("./components/PageHeader");
const { boundaryProbeRequested } = await import("./probe");

// What a user lands on when the error boundary fires: the degraded screen is rendered for real and its words are read.
describe("the degraded fallback", () => {
  const render = () =>
    renderToStaticMarkup(
      <DegradedSign error={new Error("wagmi exploded")} pending={null} onBusy={() => {}} />,
    );

  it("calls the page what the page is called, from the one producer", () => {
    const html = render();
    // Derived from the shared constant, so a rewrite of the subtitle still passes.
    expect(html).toContain(PAGE_TITLE);
    expect(html).toContain(PAGE_SUBTITLE);
  });

  it("no longer describes the product the page used to be", () => {
    // The retired sentence describes a page that no longer exists.
    const html = render();
    // Non-vacuity: the page must render and not say it, not merely render nothing.
    expect(html).toContain(PAGE_TITLE);
    expect(html).not.toContain("Mandate signature ceremonies.");
  });

  it("says where the user is, what is missing, and that setup survived", () => {
    const html = render();
    // Three orientation facts, each separately losable: this is a simpler view, the user can still approve, and setup is not gone.
    expect(html, "must say this is a simpler view of the same page").toContain("simpler version");
    expect(html, "must say what still works here").toContain("approve changes");
    expect(html, "must answer the question a mid-setup reader asks first").toContain("Nothing is lost");
    expect(html, "must say reloading restores the full page").toContain("full page back");
  });

  it("still carries the wallet-free signing path and keeps the raw cause off screen", () => {
    const html = render();
    // The wallet-free signing path must survive any orientation rewrite: the page still promises approval works here.
    expect(html).toContain("You can still approve changes below");
    // The cause goes to the console, never onto the page.
    expect(html).not.toContain("wagmi exploded");
  });
});

// The trigger matches the exact word only: a truthy check would be easy to hit by accident on a signing page.
describe("the deliberate boundary trip", () => {
  it("fires only for the word, and only for the word", () => {
    expect(boundaryProbeRequested("?crash=boundary")).toBe(true);
    expect(boundaryProbeRequested("?token=abc&crash=boundary")).toBe(true);
    for (const stray of ["", "?crash=1", "?crash=true", "?crash=", "?crash=Boundary", "?tab=wizard"]) {
      expect(boundaryProbeRequested(stray), `${stray} must not trip the boundary`).toBe(false);
    }
  });
});

// The shipped artifact is checked too: a needle in the JSX can appear zero times in `dist`. The retirement of the stale sentence
// and the arrival of the trigger are both measured against the committed bundle.
describe("the shipped bundle", () => {
  const bundle = readFileSync(fileURLToPath(new URL("../dist/index.html", import.meta.url)), "utf8");

  // Asserted as booleans: a failed `toContain` against a 5MB string prints the 5MB string.
  it("has a bundle to read", () => {
    // Positive control: every claim below passes vacuously against an empty string.
    expect(bundle.length).toBeGreaterThan(100_000);
    expect(bundle.includes(PAGE_SUBTITLE), "the page's own subtitle is not in it").toBe(true);
  });

  it("no longer ships the sentence about the product the page used to be", () => {
    expect(bundle.includes("Mandate signature ceremonies."), "the retired sentence is back").toBe(false);
  });

  it("ships the deliberate trigger, so the screen can be looked at", () => {
    // `data-degraded-sign` is markup and in no stylesheet, so it proves the fallback compiled in; the probe's message proves the
    // trigger shipped with it.
    expect(bundle.includes("data-degraded-sign"), "the fallback screen did not compile in").toBe(true);
    expect(bundle.includes("deliberate boundary probe"), "the trigger did not ship").toBe(true);
  });
});
