import type {NetworkCapability,OnboardingStatus} from '../api';
import type {OwnerRoute} from './ownerNavigation';
/** Restore only a verified source-bound journey for this exact destination. */
export function resumeSetupRoute(route:OwnerRoute,status:OnboardingStatus,networks:NetworkCapability[]):OwnerRoute|null {
 const saved=status.setup_resume,destination=route.scope;
 if(route.page!=='setup'||route.journey||!destination||!saved)return null;
 const address=(v:unknown):v is string=>typeof v==='string'&&/^0x[0-9a-fA-F]{40}$/.test(v)&&!/^0x0{40}$/.test(v);
 if(saved.safe!==destination.safe||saved.chain_id!==destination.chainId||saved.chain!==destination.chain||!address(saved.address)||saved.address.toLowerCase()!==destination.address.toLowerCase())throw new Error('Saved setup destination changed.');
 const sourceNetwork=networks.find(n=>n.chain_id===saved.source_chain_id);
 if(!saved.source_safe||!address(saved.source_address)||!sourceNetwork||sourceNetwork.chain_id===destination.chainId)throw new Error('Saved setup source is unavailable.');
 const source={safe:saved.source_safe,chain:sourceNetwork.chain,chainId:sourceNetwork.chain_id,address:saved.source_address};
 return {...route,journey:{kind:'add-chain',source,destination:{chain:destination.chain,chainId:destination.chainId,scope:destination},returnTo:'manage_networks'},returnTo:route.returnTo??{page:'settings',group:'safe',item:'owners-networks',scope:source}};
}

/** Add a network, reopened without a network, resumes the one add-a-network setup already in progress from this Safe. None or
 * several: the user is asked. A network the owner has just picked always wins over a resume, and a network Orbit still lists
 * but whose setup is already done (`done`) is never resumed. */
export function resumeAddChain(route:OwnerRoute,status:{add_chain_in_progress?:{chain:string;chain_id:number}[]}|null|undefined,networks:NetworkCapability[],
 opts:{picked?:string;done?:ReadonlySet<string>}={}):OwnerRoute|null {
 if(route.page!=='setup'||route.journey?.kind!=='add-chain'||route.journey.destination)return null;
 if(opts.picked)return null;
 const open=(status?.add_chain_in_progress??[]).filter(e=>!opts.done?.has(e.chain));
 if(open.length!==1)return null;
 const network=networks.find(n=>n.chain===open[0].chain&&n.chain_id===open[0].chain_id);
 if(!network||network.chain_id===route.journey.source.chainId)return null;
 return {...route,section:'progress',journey:{...route.journey,destination:{chain:network.chain,chainId:network.chain_id}}};
}

/** Back to the network choice, with no destination chosen. */
export function chooseAnotherNetwork(route:OwnerRoute):OwnerRoute {
 if(route.journey?.kind!=='add-chain')return route;
 const {destination:_destination,...journey}=route.journey;
 return {...route,section:'network',journey};
}
