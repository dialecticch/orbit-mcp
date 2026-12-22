import type { WizardState } from "./types";

/** Changes whenever a step of the setup list changes state. */
export const stepsKey = (rail: WizardState | null) => rail?.stages.map(s => `${s.id}:${s.status.kind}`).join() ?? "";
