import { describe, expect, it, vi } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { Trouble } from "./Trouble";
import { Outcome } from "./Wizard";

// Minimal UI: one sentence and recovery action; diagnostics stay with the agent.
describe("the shared trouble card", () => {
  it("renders the sentence and one primary without raw diagnostics or disclosures", () => {
    const html = renderToStaticMarkup(<Trouble headline="Setup status could not be read." sentence="Check again in a moment; nothing was changed." primary={{ label: "Check again", onClick: vi.fn() }} stop="setup-status-error"/>);
    expect(html).toContain('data-stop="setup-status-error"');
    expect(html).not.toContain("<details");
    expect(html.match(/class="wz-primary"/g)).toHaveLength(1);
    expect(html).not.toContain('class="warn"');
    expect(html).not.toContain("bad gateway");
    expect(html).not.toContain("Technical details");
    expect(html).toContain('role="alert">Check again in a moment');
  });
  it("inline, without a headline, is a div with no primary when none is given and no disclosure when there is no raw text", () => {
    const html = renderToStaticMarkup(<Trouble sentence="Setup paused at Create your wallet, controlled by your approval keys."/>);
    expect(html.startsWith('<div class="wz-trouble"')).toBe(true);
    expect(html).not.toContain("wz-primary");
    expect(html).not.toContain("<details");
  });
});

// The envelope outcomes are headline + sentence + one primary; the transport diagnostic is never the lede.
describe("envelope outcome cards", () => {
  const why = "no answer from Orbit at http://127.0.0.1:7777/api/onboarding/rail (TypeError: Failed to fetch) — the server is not running, or not on this port";
  it.each([
    ["unreachable", "Orbit isn’t answering.", "Reconnect"],
    ["malformed", "Orbit sent an answer this page can’t read.", "Reload"],
    ["invalid_rail", "Orbit sent an answer this page can’t read.", "Reload"],
    ["could_not_observe", "Could not check Base right now.", "Check again"],
    // Set up the connection here; the diagnostic is never the lede.
    ["not_addressable", "Connect Orbit to Base.", "Check again"],
  ] as const)("%s", (outcome, headline, primary) => {
    const html = renderToStaticMarkup(<Outcome env={{ outcome, chain: "base", why, actor: "kit" } as never} onRetry={vi.fn()}/>);
    expect(html).toContain(headline);
    expect(html).toContain(`>${primary}<`);
    expect(html.match(/class="wz-primary"/g)).toHaveLength(1);
    for (const gone of ["Your move", "Ours. This is a bug", "The curator's move"]) expect(html).not.toContain(gone);
    expect(html).not.toContain("Technical details");
    expect(html).not.toContain("Failed to fetch");
    // The wordmark ORBIT belongs to the header; sentences say Orbit.
    expect(html).not.toContain("ORBIT");
  });
});
