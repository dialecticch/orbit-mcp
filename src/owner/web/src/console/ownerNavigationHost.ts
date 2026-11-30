import {useCallback,useEffect,useRef,useState} from 'react';
import {parseLegacySetupChain,parseOwnerNavigation,serializeOwnerNavigation,type NetworkIdentity,type OwnerRoute,type ParseResult} from './ownerNavigation';
const oldKeys=['tab','chain','manage_view','safe','safe_address','chain_id','source','destination','flow','screen','phase'];
/** Host-owned URL construction. Authentication remains in the URL, never in route/history state. */
export function navigationUrl(location:{pathname:string;search:string;hash:string},route:OwnerRoute):string {
 const q=new URLSearchParams(location.search);
 for(const key of [...q.keys()])if(key.startsWith('nav_')||oldKeys.includes(key))q.delete(key);
 new URLSearchParams(serializeOwnerNavigation(route)).forEach((value,key)=>q.set(key,value));
 return location.pathname+'?'+q.toString()+location.hash;
}
export function readNavigation(search:string,networks:readonly NetworkIdentity[]):ParseResult {
 const parsed=parseOwnerNavigation(search);
 return parsed.kind==='recovery' ? parseLegacySetupChain(search,networks) : parsed;
}
export type Navigate=(route:OwnerRoute,replace?:boolean)=>void;
export function useOwnerNavigation(networks:readonly NetworkIdentity[]) {
 const [state,setState]=useState(()=>({revision:0,readRevision:0,current:readNavigation(typeof location==='undefined'?'':location.search,networks)}));
 const generation=useRef(0);
 const networkRef=useRef(networks);networkRef.current=networks;
 useEffect(()=>{
  const read=()=>{generation.current++;setState(s=>({revision:s.revision+1,readRevision:s.readRevision+1,current:readNavigation(location.search,networkRef.current)}));};
  window.addEventListener('popstate',read);return()=>window.removeEventListener('popstate',read);
 },[]);
 const navigate=useCallback<Navigate>((route,replace=false)=>{
  // Validate before touching URL or state; no raw authenticated URL is retained.
  let current:ParseResult;
  try{current=parseOwnerNavigation(serializeOwnerNavigation(route));}
  catch{generation.current++;setState(s=>({...s,revision:s.revision+1,current:{kind:'recovery',issues:[{code:'invalid_route',field:'navigation'}]}}));return;}
  if(current.kind!=='route')return;
  const url=navigationUrl(location,current.route);
  history[replace?'replaceState':'pushState']({orbitNavigation:true},'',url);
  generation.current++;setState(s=>({...s,revision:s.revision+1,current}));
 },[]);
 const retry=useCallback(()=>{generation.current++;setState(s=>({...s,revision:s.revision+1,readRevision:s.readRevision+1}));},[]);
 return {...state,navigate,retry,generation};
}
