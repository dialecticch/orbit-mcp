import { expect, it } from "vitest";
import { ruleDef, ruleValue, inheritsGlobal } from "./rulesModel";
// Rules shows each setting once, in the same plain words as the limits review.
it("loss rows read as the limits review does", () => {
  expect(ruleDef("circuit_breaker.bleed_threshold")?.label).toBe("An action counts as losing when it loses");
  expect(ruleValue("circuit_breaker.bleed_threshold", "0.3")).toBe("30% or more of the most one action may lose");
  expect(ruleDef("circuit_breaker.max_bleeding_actions")?.label).toBe("Pause after this many losing actions");
  expect(ruleValue("circuit_breaker.max_bleeding_actions", "2")).toBe("2 in one loss window");
  expect(ruleDef("circuit_breaker.max_window_loss_bps_of_nav")?.label).toBe("Pause when losses in one window reach");
  expect(ruleValue("circuit_breaker.max_window_loss_bps_of_nav", "25")).toBe("0.25% of everything in your Orbit wallets");
  expect(ruleDef("circuit_breaker.window_cooldown_multiple")?.label).toBe("Loss window");
  expect(ruleValue("circuit_breaker.window_cooldown_multiple", "4")).toBe("4 times the wait between actions");
  expect(ruleValue("caps.max_position_concentration_pct", "20")).toBe("20% of everything in your Orbit wallets");
});
it("a per-network row that only inherits the global value is not a second row", () => {
  expect(inheritsGlobal({ field: "chains.base.cadence.max_actions_per_day", baseline: "<none>" } as never, undefined)).toBe(true);
  expect(inheritsGlobal({ field: "chains.base.scope.allow_debt_positions", baseline: "inherit" } as never, undefined)).toBe(true);
  expect(inheritsGlobal({ field: "chains.base.cadence.max_actions_per_day", baseline: "5" } as never, undefined)).toBe(false);
  expect(inheritsGlobal({ field: "global.cadence.max_actions_per_day", baseline: "<none>" } as never, undefined)).toBe(false);
});
