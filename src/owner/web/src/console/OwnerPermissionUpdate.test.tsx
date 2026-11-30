import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { ApprovalCovers, approvalReview } from "./OwnerPermissionUpdate";

describe("owner permission update review (#131, #137)", () => {
  it("shows every approval sentence, including the leverage words, and the Safe transaction number", () => {
    const text = JSON.stringify({
      tx_builder_json: { transactions: [] },
      approval_scope: [
        { package_id: "a/perps", sentence: "Approving Perps allows all 2 of its positions: BTC, ETH. These markets don't set any leverage. The only limit is your perp leverage limit: up to 3× the equity of your trading account." },
        { package_id: "a/yield", sentence: "Approving Yield allows its one position: Vault." },
      ],
      approval_scope_note: null,
      safe_nonce: 2,
    });
    const review = approvalReview(text)!;
    const html = renderToStaticMarkup(<ApprovalCovers review={review} />);
    expect(html).toContain("What this approval covers");
    expect(html).toContain("The only limit is your perp leverage limit");
    expect(html).toContain("Approving Yield allows its one position: Vault.");
    expect(html).toContain("In your Safe app this is transaction #2.");
  });

  it("shows the note instead of a list when the scope can't be summarised", () => {
    const review = approvalReview(JSON.stringify({ approval_scope: [], approval_scope_note: "This approval adds or changes 2 positions, and one of them couldn't be described here, so no summary is shown. Review the details below before you approve." }))!;
    const html = renderToStaticMarkup(<ApprovalCovers review={review} />);
    expect(html).toContain("one of them couldn");
    expect(html).not.toContain("transaction #");
  });

  it("never shows a partial list as complete", () => {
    const review = approvalReview(JSON.stringify({ approval_scope: [{ sentence: "Approving A allows its one position: X." }, { package_id: "b" }] }))!;
    expect(review.sentences).toEqual([]);
    expect(review.note).toContain("couldn't be summarised");
  });
});
