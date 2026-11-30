import type {ButtonHTMLAttributes} from 'react';

/** Only familiar, contextual utilities are icon-only. Spending and workflow choices keep text. */
export function UtilityButton({icon,children,...props}:Omit<ButtonHTMLAttributes<HTMLButtonElement>,'children'> & {icon:'refresh'|'copy'|'check'|'edit'|'remove';children:string}) {
 return <button {...props} type={props.type??'button'} className={`wz-ghost wz-icon-action ${props.className??''}`} data-icon={icon} aria-label={props['aria-label']??children} title={props.title??children}>{children}</button>;
}
