import type {ReactNode} from 'react';
/** The page title, an optional one-line lede and the page's own actions. */
export function PageHead({title,sub,actions}:{title:ReactNode;sub?:ReactNode;actions?:ReactNode}) {
 return <div className="v-page-head">
  <div><h1>{title}</h1>{sub&&<p>{sub}</p>}</div>
  {actions&&<div className="v-page-actions">{actions}</div>}
 </div>;
}
