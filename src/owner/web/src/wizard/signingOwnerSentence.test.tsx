import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { SigningCard } from "./Signing";
import type { Stage } from "./types";

// The signing stop prints the owner's sentence, not the agent's.
describe("the signing stop", () => {
  it("says the owner's own sentence, never the agent's", () => {
    const agent = "review the setup batch and have the Safe owners approve and execute it. Use the configured Safe-service or owner-export submission route; setup is not executed here";
    const st: Stage = { id: "batch_proposed", label: "Setup approved", authority: "needs_owner_signature", status: { kind: "waiting", on: agent, actor: "user" } } as Stage;
    const html = renderToStaticMarkup(<SigningCard st={st} stages={[st]}/>);
    expect(html).toContain("You approve and run the setup in your Safe app.");
    expect(html).not.toContain("submission route");
    expect(html).not.toContain("review the setup batch");
  });
});
