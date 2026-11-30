import type {ReactNode} from 'react';
/** The dot styles from the prototype. Colour is never the only signal: the pill always carries words. */
export type PillStatus='done'|'waiting'|'failed'|'stopped'|'pending'|'progress'|'check'|'safe'|'neutral';
export function StatusPill({status='neutral',children}:{status?:PillStatus;children:ReactNode}) {
 return <span className={`v-pill ${status}`} data-status={status}><i aria-hidden="true"/>{children}</span>;
}
export {StatusPill as Pill};
