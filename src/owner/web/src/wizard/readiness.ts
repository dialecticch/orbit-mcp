import type { BatchPrerequisites } from "../api";

export function setupLocallyActive(prerequisites: BatchPrerequisites | null | undefined): boolean {
  return prerequisites?.execution_confirmed === true
    && (prerequisites.local_root_active === true || prerequisites.configuration_only === true);
}

/** True when owner execution is confirmed but a local rootfile still has to be attached. */
export function needsLocalRootActivation(prerequisites: BatchPrerequisites | null | undefined): boolean {
  return prerequisites?.execution_confirmed === true
    && prerequisites.local_root_active !== true
    && prerequisites.configuration_only !== true;
}

