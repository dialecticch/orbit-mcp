import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { MandateFields, REVIEW_SETTINGS, visibleFields, withFieldChange, type Field } from "./MandatePanel";

const field = (id: string, baseline: string | null): Field => ({ field: id, question: "q", accepts: "a", baseline, rationale: "r", decided: false });
const fields = [field("global.caps.per_tx", "100"), field("global.review.mode", "veto_window"), ...REVIEW_SETTINGS.map((k) => field(k, k.endsWith("quiet_hours") ? "none" : "3600"))];
const baseline = Object.fromEntries(fields.map((f) => [f.field, f.baseline ?? ""]));

describe("#123: no review in the console mandate form", () => {
  it("M-9: choosing no review clears the other review settings, so nothing is left to set by hand", () => {
    const next = withFieldChange(baseline, "global.review.mode", "no_review");
    for (const k of REVIEW_SETTINGS) expect(next[k]).toBe("none");
    expect(next["global.caps.per_tx"]).toBe("100");
    // Another mode, or another field, changes only itself.
    expect(withFieldChange(baseline, "global.review.mode", "explicit_approval")["global.review.window_s"]).toBe("3600");
    expect(withFieldChange(baseline, "global.caps.per_tx", "50")["global.review.window_s"]).toBe("3600");
  });

  it("M-8: an active no-review mandate shows no review settings beside the mode", () => {
    const active = fields.map((f) => f.field === "global.review.mode" ? field(f.field, "no_review") : REVIEW_SETTINGS.includes(f.field) ? field(f.field, "none") : f);
    const values = Object.fromEntries(active.map((f) => [f.field, f.baseline ?? ""]));
    expect(visibleFields(active, values).map((f) => f.field)).toEqual(["global.caps.per_tx", "global.review.mode"]);
    const html = renderToStaticMarkup(<MandateFields fields={active} values={values} busy={false} readOnly onChange={() => {}} />);
    for (const k of REVIEW_SETTINGS) expect(html).not.toContain(`data-mandate-field="${k}"`);
    expect(html).toContain('data-mandate-field="global.review.mode"');
    expect(html).not.toContain("No limit");
  });

  it("other modes keep every review setting", () => {
    expect(visibleFields(fields, baseline)).toHaveLength(fields.length);
  });
});
