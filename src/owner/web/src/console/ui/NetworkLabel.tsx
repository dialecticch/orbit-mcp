import {chainIcon,chainName} from '../ChainIcon';
/** A network's icon and proper name. `iconOnly` keeps the name for screen readers. */
export function NetworkLabel({chain,iconOnly=false}:{chain:string|number;iconOnly?:boolean}) {
 const name=chainName(chain),icon=chainIcon(String(chain));
 return <span className="v-net" data-network={String(chain)}>
  {icon&&<img src={icon} alt="" aria-hidden="true"/>}
  {iconOnly?<span className="v-sr">{name}</span>:name}
 </span>;
}
