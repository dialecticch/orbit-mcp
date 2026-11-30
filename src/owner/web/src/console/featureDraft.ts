import { isAddress } from 'viem';

export interface FeatureDraftStatus {
  chain:string;
  safe?:string|null;
  safe_address?:string|null;
  scope?:{chain_id:number;draft_scope:string;draft_editable:boolean};
  draft_origin?:'chain'|'safe'|'defaults'|'legacy_values_require_confirmation'|'legacy_unassigned';
  draft:{revision:string;safe_address?:string|null};
}
const canonical=(chain:string)=>({eth:'mainnet',ethereum:'mainnet',op:'optimism',hyperliquid:'hyperevm',hypeevm:'hyperevm'}[chain.toLowerCase()]??chain.toLowerCase());
export function featureIdentity(status:FeatureDraftStatus|null,chain:string){return `${canonical(chain)}:${status?.safe??''}:${(status?.safe_address??status?.draft.safe_address??'').toLowerCase()}`;}
export function requireFeatureScope(status:FeatureDraftStatus,chain:string,safe?:string,address?:string){
  if(canonical(status.chain)!==canonical(chain)||(safe&&status.safe!==safe)||(address&&(status.safe_address??'').toLowerCase()!==address.toLowerCase()))throw new Error('Feature response belongs to a different wallet or chain. Refresh the selected wallet.');
  if(status.safe_address&&status.draft.safe_address!==status.safe_address)throw new Error('Draft wallet identity is unavailable or inconsistent.');
}
export function featureMutation(status:FeatureDraftStatus|null,chain:string,args:Record<string,unknown>,confirmation=false){
  if(!status)throw new Error('Read the current draft before changing it.');
  requireFeatureScope(status,chain);
  if(!status.draft.revision||status.scope?.draft_editable===false)throw new Error('This draft is unavailable for editing. Refresh it.');
  const address=status.safe_address??status.draft.safe_address;
  if((status.safe||status.scope?.draft_scope==='safe')&&(!address||!isAddress(address)||/^0x0{40}$/i.test(address)))throw new Error('Current wallet identity is unavailable. Refresh before editing.');
  return {...args,chain:status.chain,...(status.safe?{safe:status.safe}:{}),...(address?{expected_safe:address}:{}),...(!confirmation?{expected_revision:status.draft.revision}:{})};
}
