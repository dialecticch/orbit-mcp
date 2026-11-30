/** An on/off switch. Name it with `label` (or `labelledBy` when a visible label exists). */
export function Toggle({checked,onChange,label,labelledBy,disabled=false}:{checked:boolean;onChange:(next:boolean)=>void;label?:string;labelledBy?:string;disabled?:boolean}) {
 return <button type="button" role="switch" className="v-toggle" aria-checked={checked} aria-label={labelledBy?undefined:label} aria-labelledby={labelledBy} disabled={disabled} onClick={()=>onChange(!checked)}/>;
}
