import type {ReactNode} from 'react';
/** Sticks to the bottom of a page while there are unsaved edits. The message
 * is announced as it changes ("2 changes. You'll sign once to apply them."). */
export function Savebar({message,children}:{message:ReactNode;children:ReactNode}) {
 return <div className="v-savebar" role="region" aria-label="Your changes">
  <span className="v-savebar-text" aria-live="polite">{message}</span>
  <div className="v-savebar-actions">{children}</div>
 </div>;
}
