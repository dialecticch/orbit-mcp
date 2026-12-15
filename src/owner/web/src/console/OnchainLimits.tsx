// The limits each wallet keeps itself, on the Rules page. Reads fan out in parallel per wallet (the live module
// read, fee top-ups, token transfers and perp markets), each with its own error, so one failing wallet never blanks
// the page. Edits go through the module-settings prepare into that wallet's checkout draft; nothing is signed here.
import {useEffect,useMemo,useState} from 'react';
import {formatUnits} from 'viem';
import {consoleCall,getModuleSettings} from '../api';
import type {AllowlistStatus} from '../wizard/Erc20Allowlist';
import type {GasStatus} from '../wizard/GasTopUp';
import {chainName} from './ChainIcon';
import {requireFeatureScope} from './featureDraft';
import {controlInteger,controlValue,prepareControl,snapshotMatches,type ControlKey,type ControlReview,type ControlSnapshot} from './OnchainControlsPanel';
import type {SafeScope} from './ownerNavigation';
import {isWaitChoice} from '../components/WaitChoice';
import {cellKey,changedCells} from './rulesModel';

export type Read<T>={state:'loading'}|{state:'error'}|{state:'ok';value:T};
export interface PerpStatus {package_installed?:boolean;active?:{status?:string;markets?:{label:string}[]}}
export interface NetworkReads {module:Read<ControlSnapshot>;gas:Read<GasStatus>;erc20:Read<AllowlistStatus>;perps:Read<PerpStatus>}
const LOADING:NetworkReads={module:{state:'loading'},gas:{state:'loading'},erc20:{state:'loading'},perps:{state:'loading'}};

/** Reads one Safe's four sources at once, each settling on its own. */
export function readNetwork(scope:SafeScope,set:(part:Partial<NetworkReads>)=>void):void {
 const settle=<K extends keyof NetworkReads>(key:K,p:Promise<unknown>)=>{p.then(value=>set({[key]:{state:'ok',value}} as Partial<NetworkReads>),()=>set({[key]:{state:'error'}} as Partial<NetworkReads>));};
 settle('module',getModuleSettings(scope.safe).then(raw=>{const data=raw as unknown as {machine:string;snapshot:ControlSnapshot|null};if(data.machine!==scope.safe||!data.snapshot||!snapshotMatches(data.snapshot,scope))throw new Error('unreadable');return data.snapshot;}));
 settle('gas',consoleCall<GasStatus>('get_gas_top_up',{chain:scope.chain,safe:scope.safe}).then(s=>{requireFeatureScope(s,scope.chain,scope.safe,scope.address);return s;}));
 settle('erc20',consoleCall<AllowlistStatus>('get_erc20_allowlist',{chain:scope.chain,safe:scope.safe}).then(s=>{requireFeatureScope(s,scope.chain,scope.safe,scope.address);return s;}));
 settle('perps',consoleCall<PerpStatus>('get_perp_permissions',{safe:scope.safe}));
}
function useNetworkReads(scopes:readonly SafeScope[]) {
 const key=scopes.map(s=>`${s.safe}:${s.chainId}:${s.address}`).join('|');
 const [reads,setReads]=useState<Record<string,NetworkReads>>({});
 useEffect(()=>{
  let alive=true;
  setReads(Object.fromEntries(scopes.map(s=>[s.safe,LOADING])));
  for(const s of scopes)readNetwork(s,part=>{if(alive)setReads(old=>({...old,[s.safe]:{...(old[s.safe]??LOADING),...part}}));});
  return()=>{alive=false;};
 },[key]); // eslint-disable-line react-hooks/exhaustive-deps
 const retry=(safe:string)=>{const s=scopes.find(x=>x.safe===safe);if(!s)return;setReads(old=>({...old,[safe]:LOADING}));readNetwork(s,part=>setReads(old=>({...old,[safe]:{...(old[safe]??LOADING),...part}})));};
 return {reads,retry};
}

const amount=(base:string,unit:string|undefined)=>/^\d+$/.test(base)?`${formatUnits(BigInt(base),18)}${unit?` ${unit}`:''}`:base;
/** One fixed top-up amount, for the agent's wallet or the watchdog's. */
export function topUpWords(gas:GasStatus,role:'operator'|'guardian'):string {
 if(gas.package_installed===false)return 'Not set up';
 const p=gas.active_permission;
 if(!p||!['permission_available','absent'].includes(p.status))return 'Unavailable';
 const who=(role==='operator'?gas.operator_address:gas.guardian_address)?.toLowerCase();
 const row=who?p.permissions?.find(x=>x.recipient.toLowerCase()===who):undefined;
 return row?amount(row.amount_base_units,gas.draft?.values?.unit):'None';
}

/** Our own messages (a network changed since it was read) pass through; anything else is the plain fallback. */
function plainFailure(e:unknown):string {
 const m=(e as Error)?.message??'';
 return /changed since it was read/.test(m)?m:'That didn’t go through. Nothing changed.';
}

/** Stages one prepared review into that Safe's checkout draft. */
export type StageControl=(scope:SafeScope,module:string,review:ControlReview)=>Promise<void>;

/** What the Rules page needs from the wallets' own limits: the reads, your edits, and the one submit. */
export interface OnchainRulesState {
 reads:Readonly<Record<string,NetworkReads>>;retry:(safe:string)=>void;
 /** The value shown in a cell: your edit, else what the wallet keeps now. */ current:(key:ControlKey,safe:string)=>string|null;
 draft:Readonly<Record<string,string>>;errors:Readonly<Record<string,string>>;
 onDraft:(cell:string,next:{wire:string}|{error:string})=>void;undo:(cell:string)=>void;
 changes:{key:ControlKey;safe:string;value:string}[];
 busy:boolean;failure:string|null;
 /** Adds every change to its wallet's pending changes; the wallets it reached. Nothing when it fails part way. */ submit:()=>Promise<SafeScope[]|null>;
 discard:()=>void;
}
export function useOnchainRules({scopes,modules,stage}:{scopes:readonly SafeScope[];modules:Readonly<Record<string,string>>;
 /** Absent when pending changes are not available in this build. */ stage?:StageControl}):OnchainRulesState {
 const {reads,retry}=useNetworkReads(scopes);
 const [draft,setDraft]=useState<Record<string,string>>({}),[errors,setErrors]=useState<Record<string,string>>({}),[busy,setBusy]=useState(false),[failure,setFailure]=useState<string|null>(null);
 const current=(key:ControlKey,safe:string)=>{const r=reads[safe]?.module;return r?.state==='ok'?(controlValue({kind:'set_control',field:key,value:''},r.value.state) as string|null):null;};
 const changes=useMemo(()=>changedCells(draft,current),[draft,reads]); // eslint-disable-line react-hooks/exhaustive-deps
 const submit=async():Promise<SafeScope[]|null>=>{
  if(!stage||busy||!changes.length||Object.keys(errors).length)return null;
  const bad:Record<string,string>={};
  for(const c of changes){try{controlInteger(c.value,c.key.endsWith('_bps'));if(c.key.endsWith('_cooldown_seconds')&&!isWaitChoice(c.value))throw new Error();}catch{bad[cellKey(c.key,c.safe)]='This value can’t be used here.';}}
  setErrors(bad);if(Object.keys(bad).length)return null;
  setBusy(true);setFailure(null);const staged:SafeScope[]=[];
  try{
   for(const c of changes){
    const scope=scopes.find(s=>s.safe===c.safe)!,r=reads[c.safe]?.module,module=modules[c.safe];
    if(r?.state!=='ok'||!module||r.value.module.toLowerCase()!==module.toLowerCase())throw new Error(`${chainName(scope.chain)} changed since it was read. Try again.`);
    const prepared=await prepareControl(scope,r.value,{kind:'set_control',field:c.key,value:c.value});
    await stage(scope,module,prepared);
    if(!staged.includes(scope))staged.push(scope);
   }
   setDraft({});return staged;
  }catch(e){setFailure(`${staged.length?`Added the changes for ${staged.map(s=>chainName(s.chain)).join(' and ')}. `:''}${plainFailure(e)}`);return null;}
  finally{setBusy(false);}
 };
 return {reads,retry,current,draft,errors,changes,busy,failure,submit,
  // A usable value goes to the draft; one that isn't leaves the draft as it was and blocks Review with its plain reason.
  onDraft:(cell,next)=>{if('wire' in next){setDraft(d=>({...d,[cell]:next.wire}));setErrors(e=>{const{[cell]:_,...rest}=e;return rest;});}else setErrors(e=>({...e,[cell]:next.error}));},
  undo:cell=>{setDraft(d=>{const{[cell]:_,...rest}=d;return rest;});setErrors(e=>{const{[cell]:_,...rest}=e;return rest;});},
  discard:()=>{setDraft({});setErrors({});setFailure(null);}};
}
