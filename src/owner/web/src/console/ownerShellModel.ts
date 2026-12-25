import {consoleCall,type ReviewedBatchStatus} from '../api';
import type {PackageRow,PackageList} from './PackagesPanel';
import type {ManagedSafe} from './Console';
import {serializeOwnerNavigation,resolveOwnerNavigation,reviewedBatchIdentity,type OwnerRoute,type SafeScope,type NetworkIdentity} from './ownerNavigation';
import type {AddChainContext} from './ownerShellAdapters';
export function scopeForSafe(safe:ManagedSafe,networks:readonly NetworkIdentity[]):SafeScope|null {
 const rows=networks.filter(n=>n.chain===safe.chain);
 if(rows.length!==1)return null;
 const scope={safe:safe.name,chain:safe.chain,chainId:rows[0].chain_id,address:safe.safe.toLowerCase(),...(safe.ownership_not_confirmed?{notConfirmed:true as const}:{}),...(safe.not_set_up?{notSetUp:true as const}:{})};
 try{serializeOwnerNavigation({page:'settings',scope});return scope;}catch{return null;}
}
/** Scope/read identity excludes purely presentational section/search changes. */
export function routeReadKey(route:OwnerRoute):string {return JSON.stringify([route.scope,route.journey,route.packageId,route.review,route.returnTo?.scope]);}
export async function readNavigationCatalog(route:OwnerRoute):Promise<PackageRow[]|undefined> {
 if(!route.packageId||!route.scope||route.page==='packages')return undefined;
 const result=await consoleCall<PackageList>('list_packages',{chain:route.scope.chainId});
 if(!Array.isArray(result.packages))throw new Error('Package catalog is unavailable.');
 return result.packages;
}
export function exactReviewedStatus(route:OwnerRoute,result:ReviewedBatchStatus):boolean {
 const id=reviewedBatchIdentity(route);
 return !!id&&result.safe===id.safe&&result.safe_address.toLowerCase()===id.expected_safe.toLowerCase()&&result.chain_id===id.expected_chain_id&&result.chain===route.scope?.chain&&result.safe_tx_hash.toLowerCase()===id.safe_tx_hash.toLowerCase();
}
/** get_add_chain_context in the one identity shape: the source by name
 * with its checks, the network being added, the destination once it exists. */
export function addChainContextArgs(route:OwnerRoute) {
 const j=route.journey;
 if(j?.kind!=='add-chain'||!j.destination)return null;
 const d=j.destination;
 return {source_safe:j.source.safe,expected_source_safe:j.source.address,expected_source_chain_id:j.source.chainId,chain:d.chain,expected_chain_id:d.chainId,
 ...(d.scope?{safe:d.scope.safe,expected_safe:d.scope.address}:{}),return_to:j.returnTo};
}
export function exactAddChainContext(route:OwnerRoute,context:AddChainContext):boolean {
 const j=route.journey;if(j?.kind!=='add-chain'||!j.destination)return false;
 const d=j.destination,src=context.source,dst=context.destination,back=context.return_to;
 return !!context.revision&&src.machine===j.source.safe&&src.chain===j.source.chain&&src.chain_id===j.source.chainId&&src.safe.toLowerCase()===j.source.address.toLowerCase()&&dst.chain===d.chain&&dst.chain_id===d.chainId&&(!d.scope||(dst.machine===d.scope.safe&&dst.safe?.toLowerCase()===d.scope.address.toLowerCase()))&&back.page===j.returnTo&&back.source_machine===j.source.safe&&back.source_chain_id===j.source.chainId&&back.source_safe.toLowerCase()===j.source.address.toLowerCase();
}
export function resolveScopeOnly(route:OwnerRoute,safes:ManagedSafe[],networks:readonly NetworkIdentity[]) {
 const {packageId:_package,review:_review,...scopeOnly}=route;
 return resolveOwnerNavigation(scopeOnly,{safes,networks});
}
