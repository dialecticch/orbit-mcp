import type { ReactNode } from "react";

/** One action on a trouble card: a label and what it does. */
export interface TroubleAction { label: string; onClick?: () => void; disabled?: boolean; href?: string }

/**
 * The shared trouble card. One calm sentence saying what happened and
 * what happens next, exactly one primary action, at most one secondary, and
 * diagnostics remain available to the agent, not in a disclosure. The red `.warn` box is not used in the
 * wizard; `role="alert"` sits on the sentence.
 */
export function Trouble({ headline, sentence, primary, secondary, note, stop, children }: {
  /** Only when the trouble owns the screen; inline troubles have no headline. */
  headline?: string;
  sentence: string;
  primary?: TroubleAction;
  secondary?: TroubleAction;
  /** One extra plain line under the sentence, when the spec names one. */
  note?: string;
  /** The data-stop value when the card owns the screen. */
  stop?: string;
  children?: ReactNode;
}) {
  const action = (a: TroubleAction, cls: string) => a.href
    ? <a className={cls} href={a.href}>{a.label}</a>
    : <button type="button" className={cls} disabled={a.disabled} onClick={a.onClick}>{a.label}</button>;
  const body = <>
    {headline && <h2 className="wz-h">{headline}</h2>}
    <p className="wz-lede" role="alert">{sentence}</p>
    {note && <p className="wz-small">{note}</p>}
    {primary && action(primary, "wz-primary")}
    {secondary && action(secondary, "wz-ghost")}
    {children}
  </>;
  return headline ? <section className="wz-stop" data-stop={stop ?? "trouble"} data-trouble>{body}</section> : <div className="wz-trouble" data-trouble>{body}</div>;
}
