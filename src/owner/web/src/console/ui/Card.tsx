import type {HTMLAttributes,ReactNode} from 'react';
/** A surface with a hairline border. Use `as="section"` with a CardHead for a titled region. */
export function Card({as:Tag='div',className,children,...rest}:{as?:'div'|'section'|'article'|'aside';className?:string;children:ReactNode}&Omit<HTMLAttributes<HTMLElement>,'className'|'children'>) {
 return <Tag className={className?`v-card ${className}`:'v-card'} {...rest}>{children}</Tag>;
}
/** A card's title row: the title (h2 by default), an optional sub line and actions on the right. */
export function CardHead({title,sub,actions,level=2,id}:{title:ReactNode;sub?:ReactNode;actions?:ReactNode;level?:2|3;id?:string}) {
 const H=level===3?'h3':'h2';
 return <div className="v-card-head">
  <div><H id={id}>{title}</H>{sub&&<p>{sub}</p>}</div>
  {actions&&<div className="v-card-actions">{actions}</div>}
 </div>;
}
export function CardBody({children}:{children:ReactNode}) {return <div className="v-card-body">{children}</div>;}
