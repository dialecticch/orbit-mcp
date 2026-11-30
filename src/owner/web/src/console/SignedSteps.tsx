import { OTHER_LABEL, stepLabel, type LabelContext } from "../callLabels";

/**
 * What the owners approve, one plain line per step. The exact target, function, arguments and provenance are what
 * they sign, so they are kept, collapsed under "Technical details", never shown as the step itself.
 * The plain line is safe on its own, without relying on the server's allow-list: a call gets a friendly label only
 * when its target is this Safe or its module and its function is known; anything else reads "Another change.
 * Check the technical details", with the details open. Calls that change who controls the Safe are named plainly.
 */
export interface SignedStep { label: string; open?: boolean; technical: { label: string; value: string }[] }
/** The Safe and its module are required: without them no call gets a friendly label. */
export type StepScope = LabelContext;

/** A typed call (target, signature, arguments, the server's own summary). */
export function typedStep(call: { to: string; sig: string; args: unknown; summary: string }, scope: StepScope): SignedStep {
  const args = Array.isArray(call.args) ? call.args.map(String) : [];
  return { ...stepLabel({ to: call.to, sig: call.sig, args, summary: call.summary }, scope), technical: [{ label: "Step", value: call.summary }, { label: "Target", value: call.to }, { label: "Function", value: call.sig }, { label: "Arguments", value: typeof call.args === "string" ? call.args : JSON.stringify(call.args, null, 2) ?? "" }] };
}

/** A call known only by its text, as older reviews stored it: "[n] to=0x…: summary". */
export function textStep(call: string, scope: StepScope): SignedStep {
  const parsed = /^\[\d+\]\s*to=(0x[0-9a-fA-F]{40}):\s*(.*)$/s.exec(call);
  const technical = [{ label: "Step", value: call }];
  if (!parsed) return { label: OTHER_LABEL, open: true, technical };
  const [, to, tail] = parsed;
  const args = /^\w+\(([^)]*)\)/.exec(tail)?.[1]?.split(",").map(s => s.trim()).filter(Boolean) ?? [];
  return { ...stepLabel({ to, sig: "", args, summary: tail }, scope), technical };
}

export function SignedSteps({ steps }: { steps: SignedStep[] }) {
  return <>
    <ol>{steps.map((step, i) => <li key={i}>{step.label}</li>)}</ol>
    <details className="signed-technical" open={steps.some(s => s.open) || undefined}><summary>Technical details</summary>
      <ol>{steps.map((step, i) => <li key={i} style={{ overflowWrap: "anywhere" }}><dl className="readable-details">{step.technical.map(row => <div key={row.label}><dt>{row.label}</dt><dd><code>{row.value}</code></dd></div>)}</dl></li>)}</ol>
    </details>
  </>;
}
