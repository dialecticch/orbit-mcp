import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { MandateFields, type Field } from "./MandatePanel";

describe("the renewal consent in the mandate editor", () => {
  it("sits in its own group, not under Other", () => {
    const field: Field = { field: "global.auto_renew", question: "q", accepts: "a", baseline: "none", rationale: "r", decided: true };
    const html = renderToStaticMarkup(<MandateFields fields={[field]} values={{}} busy={false} onChange={() => {}} />);
    expect(html).toContain("Subscription");
    expect(html).not.toContain(">Other");
  });
});
