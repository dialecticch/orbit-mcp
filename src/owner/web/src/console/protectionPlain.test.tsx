import { act, create } from "react-test-renderer";
import { expect, it } from "vitest";
import { MandateFields } from "./MandatePanel";
// Settings › Protection shows the same plain values as Rules ("30% or more…", "0.25% of everything…").
const field = (f: string, baseline: string) => ({ field: f, baseline, accepts: "", rationale: "" }) as never;
it("shows the protection limits in the same plain words as Rules", async () => {
  let view!: ReturnType<typeof create>;
  const fields = [field("global.circuit_breaker.bleed_threshold", "0.3"), field("global.circuit_breaker.max_window_loss_bps_of_nav", "25"), field("global.circuit_breaker.window_cooldown_multiple", "4")];
  await act(async () => { view = create(<MandateFields fields={fields} values={{}} busy={false} plainRules onChange={() => {}}/>); });
  const t = JSON.stringify(view.toJSON());
  expect(t).toContain("30% or more of the most one action may lose");
  expect(t).toContain("0.25% of everything in your Orbit wallets");
  expect(t).toContain("4 times the wait between actions");
  expect(t).not.toContain("share");
});
