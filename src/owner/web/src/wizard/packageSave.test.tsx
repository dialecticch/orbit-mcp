import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { renderToStaticMarkup } from "react-dom/server";
import { act, create } from "react-test-renderer";
import { afterEach, describe, expect, it, vi } from "vitest";
import { PackageSaveTrouble, packageSaveRefusal } from "./packageSave";

afterEach(() => vi.unstubAllGlobals());

// The unpinned-catalog refusal names config keys ([packages.trusted_curators], catalog_url); the step words refusals by
// code, so those keys never reach "Your starter packages.".
const unpinned = Object.assign(new Error("catalog unavailable at https://x/v1/catalog: the package catalog comes from the curator `newcurator`, which this Orbit does not trust yet … [packages.trusted_curators] … [packages].catalog_url"), { status: 500, body: { error: "x", data: { code: "catalog_unpinned" } } });
const unverified = Object.assign(new Error("catalog unavailable at https://x: the package catalog could not be verified"), { status: 500, body: { error: "x", data: { code: "catalog_unverified" } } });

describe("saving the starter packages", () => {
  it("gives each typed refusal one plain sentence and keeps the exact words for the agent", () => {
    const a = packageSaveRefusal(unpinned), b = packageSaveRefusal(unverified), c = packageSaveRefusal(new Error("HTTP 502 select_setup_packages"));
    expect(a.sentence).toBe("These packages come from a publisher this Orbit doesn’t trust yet. Your agent can set that up.");
    expect(b.sentence).toBe("The package list couldn’t be verified, so nothing was saved. Check again in a moment.");
    expect(c.sentence).toBe("Your package choice couldn’t be saved. Try again, or ask your agent.");
    for (const r of [a, b, c]) expect(r.sentence).not.toMatch(/\[packages|catalog_url|curator|HTTP|select_setup/);
    expect(a.detail).toContain("[packages.trusted_curators]");
  });

  it("renders the sentence and a copy action, never the raw message", async () => {
    const html = renderToStaticMarkup(<PackageSaveTrouble refusal={packageSaveRefusal(unpinned)}/>);
    expect(html).toContain("Copy details for your agent");
    expect(html).not.toMatch(/\[packages|catalog_url|newcurator/);
    const writeText = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal("navigator", { clipboard: { writeText } });
    let view = create(<div/>);
    await act(async () => { view = create(<PackageSaveTrouble refusal={packageSaveRefusal(unpinned)}/>); });
    await act(async () => { view.root.findAllByType("button").find(b => b.children.join("") === "Copy details for your agent")!.props.onClick(); });
    expect(writeText).toHaveBeenCalledWith(expect.stringContaining("[packages.trusted_curators]"));
  });

  it("the step never renders a raw tool message again", () => {
    const wizard = readFileSync(fileURLToPath(new URL("./Wizard.tsx", import.meta.url)), "utf8");
    expect(wizard).not.toMatch(/>\s*\{packageSaveError[^}]*\}\s*</);
    expect(wizard).toMatch(/<PackageSaveTrouble refusal=\{packageSaveError\}\/>/);
    expect(wizard).not.toMatch(/setPackageSaveError\(String\(e\)\)/);
  });
});
