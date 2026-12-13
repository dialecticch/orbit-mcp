import { formatUnits } from "viem";
import { chainName } from "./console/ChainIcon";

/**
 * One plain label per module or Safe call, and one rule for when a call may
 * have one, for every page that shows what the owners approve: the setup
 * review and every signed-steps review.
 *
 * The rule, which never relies on the server's allow-list:
 *  - delegatecall or multiSend: named as full authority, details open;
 *  - to this Safe: only the Safe calls below have a label;
 *  - to this Safe's Orbit module: only the module calls below have a label;
 *  - anything else, or any address we cannot check: "Another change",
 *    details open.
 * Tables are Maps, so inherited names (toString, __proto__) never match.
 */
const MODULE_LABELS = new Map<string, string>([
  ["setFeedRoute", "Register an asset price feed"], ["clearFeedRoute", "Remove an asset price feed"],
  ["setAccountingCurrency", "Set the accounting currency"], ["setSwapperTargets", "Configure a swap router"],
  ["setAllowedInstrRoot", "Turn on the new instructions for your agent"],
  ["setOperatingMode", "Set the operating mode"], ["setLockdownMode", "Set lockdown mode"],
  ["removeRecipient", "Remove a bridge recipient"], ["removeGuardian", "Remove a protection wallet"],
]);
const LOSS = new Map<string, string>([["setMaxPositionIncreaseLossBps", "Position increase"], ["setMaxPositionDecreaseLossBps", "Position decrease"], ["setMaxSwapLossBps", "Swap"]]);
const WAIT = new Map<string, string>([["setInstrCooldownDuration", "Instruction wait"], ["setSwapCooldownDuration", "Swap wait"], ["setBridgeCooldownDuration", "Bridge transfer wait"]]);

export const DELEGATE_LABEL = "Let another contract act with your wallet’s full authority";
export const OTHER_LABEL = "Another change. Check the technical details";

export const method = (sig: string) => /^(\w+)\(/.exec(sig)?.[1] ?? "";
const same = (a?: string | null, b?: string | null) => !!a && !!b && a.toLowerCase() === b.toLowerCase();
const bps = (v?: string) => v && /^\d+$/.test(v) ? ` · ${formatUnits(BigInt(v), 2)}%` : "";

/** Who the owners have configured, when the page knows. Safe and module are required. */
export interface LabelContext { safe: string; module: string | null; operator?: string | null; guardian?: string | null }

/** A call to the Orbit module, by name, or null when it is not one we know. */
export function moduleCallLabel(name: string, args: string[], ctx: LabelContext, protocol?: string): string | null {
  if (name === "addOperator") return same(args[0], ctx.operator) ? "Authorize your agent’s wallet" : "Add an agent’s wallet";
  if (name === "addGuardian") return same(args[0], ctx.guardian) ? "Authorize your protection wallet" : "Add a protection wallet";
  if (name === "setMaxBridgeLossBps") return `${protocol ?? `Bridge ${args[0]}`} loss cap${bps(args[args.length - 1])}`;
  const loss = LOSS.get(name); if (loss) return `${loss} loss cap${bps(args[args.length - 1])}`;
  const wait = WAIT.get(name); if (wait) { const v = args[args.length - 1]; return `${wait}${v && /^\d+$/.test(v) ? ` · ${v} seconds` : ""}`; }
  if (name === "addRecipient") return `Bridge recipient · ${chainName(args[0])}`;
  return MODULE_LABELS.get(name) ?? null;
}

/**
 * A call to the Safe itself, by name, or null. These change who controls the
 * Safe, so each is named plainly. Enabling a module is "your Orbit module"
 * only when it is the module on record.
 */
export function safeCallLabel(name: string, args: string[], ctx: LabelContext): string | null {
  switch (name) {
    case "enableModule": return same(args[0], ctx.module) ? "Turn on Orbit for your wallet" : "Give another contract control of your wallet";
    case "disableModule": return "Remove another contract’s control of your wallet";
    case "addOwnerWithThreshold": case "removeOwner": case "swapOwner": case "changeThreshold": return "Change who approves for your wallet";
    case "setGuard": return "Let another contract block or allow your wallet’s transactions";
    case "setFallbackHandler": return "Change which contract answers calls your wallet doesn’t know";
    default: return null;
  }
}

/** A server summary plain enough to stand as the visible line. */
export function plainSummary(summary: string): boolean {
  return /^[A-Z][^()]*$/.test(summary) && !/0x[0-9a-f]/i.test(summary) && !/[_`]/.test(summary) && summary.length <= 160;
}

/** The one rule. `summary` may stand as the line only for a known module call (or a nameless one on the module). */
export function stepLabel(call: { to: string | undefined; sig: string; args: string[]; summary: string; protocol?: string }, ctx: LabelContext, opts: { useSummary?: boolean } = {}): { label: string; open?: boolean } {
  // The summary names the function only for text steps (sig ""). A typed
  // sig that fails to parse never borrows the server's words.
  const name = call.sig === "" ? method(call.summary) : method(call.sig);
  if (/delegatecall/i.test(call.summary) || name === "multiSend") return { label: DELEGATE_LABEL, open: true };
  if (same(call.to, ctx.safe)) {
    const label = safeCallLabel(name, call.args, ctx);
    // A module that is not Orbit's is named only in the
    // details, so they open.
    if (label && name === "enableModule" && !same(call.args[0], ctx.module)) return { label, open: true };
    return label ? { label } : { label: OTHER_LABEL, open: true };
  }
  if (same(call.to, ctx.module)) {
    const known = moduleCallLabel(name, call.args, ctx, call.protocol);
    if (known) return { label: opts.useSummary !== false && plainSummary(call.summary) ? call.summary : known };
    if (!name && opts.useSummary !== false && plainSummary(call.summary)) return { label: call.summary };
  }
  return { label: OTHER_LABEL, open: true };
}
