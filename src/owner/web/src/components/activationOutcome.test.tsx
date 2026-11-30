import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { Outcome } from "./SignCeremony";

// After the owner signs global limits, the answer
// names `outcome: activated` and the version, and the screen says so in
// plain words rather than the generic "Done.".
describe("after signing new limits", () => {
  it("says which limits are now active", () => {
    const html = renderToStaticMarkup(<Outcome result={{ approved: true, outcome: "activated", policy: { mandate_version: 2 } } as never}/>);
    expect(html).toContain("Your limits (v2) are active.");
    expect(html).toContain("Your agent now follows the new limits.");
    expect(html).toContain('data-outcome="activated"');
    expect(html).not.toContain("Done.");
  });

  it("says plainly when the Safe's owners could not be checked", () => {
    const html = renderToStaticMarkup(<Outcome result={{ approved: false, error: "owners_unreadable", explanation: "internal words" } as never} onRetry={() => {}}/>);
    expect(html).toContain("We couldn&#x27;t check who controls the wallet right now. Try again in a moment.");
    expect(html).toContain('data-outcome="owners_unreadable"');
    expect(html).toContain("Try again");
    expect(html).not.toContain("internal words");
    expect(html).not.toContain("That didn");
  });

  it("says plainly when the mandate covers a Safe this computer does not manage", () => {
    const html = renderToStaticMarkup(<Outcome result={{ approved: false, error: "safe_not_run_here" } as never}/>);
    expect(html).toContain("This mandate covers a wallet this computer doesn&#x27;t manage, so it can&#x27;t be activated here.");
    expect(html).toContain('data-outcome="safe_not_run_here"');
  });
});
