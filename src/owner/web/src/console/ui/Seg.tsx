/** A segmented control for tabs and filters. Each option is a toggle button
 * (aria-pressed); the group is named by `label`. */
export interface SegOption<T extends string> {id:T;label:string}
export function Seg<T extends string>({label,options,value,onChange}:{label:string;options:readonly SegOption<T>[];value:T;onChange:(next:T)=>void}) {
 return <div className="v-seg" role="group" aria-label={label}>
  {options.map(o=><button key={o.id} type="button" aria-pressed={o.id===value} data-seg-option={o.id} onClick={()=>{if(o.id!==value)onChange(o.id);}}>{o.label}</button>)}
 </div>;
}
