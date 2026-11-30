import { createContext } from "react";
import type { SafeScope } from "../console/ownerNavigation";

/** The status read's arguments: the wallet being set up when known; adding a network before it exists, the journey's source with
 *  the chain (a chain-only read is refused once more than one source Safe exists); else the chain. */
export function statusArgs(chain: string, exactScope?: Pick<SafeScope,'safe'>, sourceSafe?: string): {safe:string}|{safe:string;chain:string}|{chain:string} {
  return exactScope ? { safe: exactScope.safe } : sourceSafe ? { safe: sourceSafe, chain } : { chain };
}
/** The source wallet of the network being added, for reads deep in the setup screens (StopFund). */
export const StatusSource = createContext<string | undefined>(undefined);
