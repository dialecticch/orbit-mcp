import type {ReactNode} from 'react';
/** One plain sentence with an optional action. `error` is for something that
 * did not work; it is announced. Say what happened and what to do next. */
export function Notice({tone='info',children,action}:{tone?:'info'|'error';children:ReactNode;action?:ReactNode}) {
 return <div className={tone==='error'?'v-notice error':'v-notice'} role={tone==='error'?'alert':'status'}>
  <p className="v-notice-text">{children}</p>{action}
 </div>;
}
