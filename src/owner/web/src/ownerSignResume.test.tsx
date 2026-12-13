// The open confirm card comes back after a reload while its confirmation is still valid (plan,
// "What the owner sees"). Only the question and the request are kept, never a signature or the token.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
const sign=vi.fn();
vi.mock('wagmi',()=>({useAccount:()=>({isConnected:true}),useSignMessage:()=>({signMessageAsync:sign})}));
vi.mock('@rainbow-me/rainbowkit',()=>({useConnectModal:()=>({openConnectModal:vi.fn()})}));

const ORIGIN='http://localhost:1234';
const KEY='orbit:owner-sign-open';
const Q={sentence:'Restart the loss limit on your Safe "main".',message_to_sign:'Orbit owner confirmation\nRestart…',signing_link:'https://sign.example/#c',confirm:'c-1',expires_at:Math.floor(Date.now()/1000)+3600};

function memoryStorage(){const m=new Map<string,string>();return {m,s:{getItem:(k:string)=>m.get(k)??null,setItem:(k:string,v:string)=>{m.set(k,v);},removeItem:(k:string)=>{m.delete(k);}}};}
function page(storage:unknown,fetchMock=vi.fn(async()=>new Response('{}',{status:200}))){
 vi.stubGlobal('location',{href:`${ORIGIN}/`,origin:ORIGIN});
 vi.stubGlobal('history',{state:null,replaceState:()=>{}});
 if(storage!==undefined)vi.stubGlobal('sessionStorage',storage);
 vi.stubGlobal('fetch',fetchMock);
 return fetchMock;
}
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();vi.resetModules();sign.mockReset();});
const settle=async()=>{for(let i=0;i<4;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});};
const button=(label:string)=>view!.root.findAllByType('button').find(b=>b.children.join('')===label);

it('keeps the question and the request, never a signature or the token, and only while valid',async()=>{
 const {m,s}=memoryStorage();page(s);
 const o=await import('./ownerSign');
 o.keepOpen({path:'/api/breaker/main/reset',body:'',q:{...Q,extra:'x'} as typeof Q});
 const kept=m.get(KEY)!;
 expect(JSON.parse(kept)).toEqual({path:'/api/breaker/main/reset',body:'',q:Q});
 expect(kept).not.toMatch(/token|signature"|Bearer/i);
 expect(o.openAfterReload()).toEqual({path:'/api/breaker/main/reset',body:'',q:Q});
 expect(o.openAfterReload((Q.expires_at+1)*1000)).toBeNull();
 expect(m.has(KEY)).toBe(false);
});

it('never keeps a request carrying a credential or answering with a file',async()=>{
 const {m,s}=memoryStorage();page(s);
 const o=await import('./ownerSign');
 for(const path of ['/api/settings/safe-service','/api/settings/rpcs','/api/recovery/download']){
  o.keepOpen({path,body:'{"api_key":"k"}',q:Q});
  expect(m.has(KEY)).toBe(false);
 }
});

it('without storage, or with storage that refuses, nothing is kept and nothing fails',async()=>{
 page(undefined);
 let o=await import('./ownerSign');
 expect(()=>o.keepOpen({path:'/api/breaker/main/reset',body:'',q:Q})).not.toThrow();
 expect(o.openAfterReload()).toBeNull();
 vi.resetModules();
 const boom=()=>{throw new Error('blocked');};
 page({getItem:boom,setItem:boom,removeItem:boom});
 o=await import('./ownerSign');
 expect(()=>o.keepOpen({path:'/api/breaker/main/reset',body:'',q:Q})).not.toThrow();
 expect(o.openAfterReload()).toBeNull();
 expect(()=>o.forgetOpen()).not.toThrow();
});

it('after a reload the card is back; signing sends the kept request once, forgets it and reads the views again',async()=>{
 const {m,s}=memoryStorage();
 m.set(KEY,JSON.stringify({path:'/api/confirmations/r1/approve',body:'',q:Q}));
 const f=page(s);
 sign.mockResolvedValue('0xsig');
 const {OwnerSignDialog}=await import('./components/OwnerSignDialog');
 const onResumed=vi.fn();
 await act(async()=>{view=create(<OwnerSignDialog onResumed={onResumed}/>);});
 await settle();
 expect(view!.root.findByProps({className:'owner-sign-sentence'}).children.join('')).toBe(Q.sentence);
 await act(async()=>{button('Sign with your wallet')!.props.onClick();});
 await settle();
 expect(sign).toHaveBeenCalledWith({message:Q.message_to_sign});
 expect(f).toHaveBeenCalledTimes(1);
 const [url,init]=f.mock.calls[0] as unknown as [string,RequestInit];
 expect(url).toBe('/api/confirmations/r1/approve');
 expect(init.method).toBe('POST');
 expect(init.body).toBeUndefined();
 const h=new Headers(init.headers);
 expect(h.get('Content-Type')).toBe('application/json');
 const proof=JSON.parse(atob(h.get('x-orbit-owner-signature')!.replace(/-/g,'+').replace(/_/g,'/')));
 expect(proof).toEqual({confirm:'c-1',signature:'0xsig'});
 expect(m.has(KEY)).toBe(false);
 expect(view!.toJSON()).toBeNull();
 expect(onResumed).toHaveBeenCalledTimes(1);
});

it('an expired card does not come back',async()=>{
 const {m,s}=memoryStorage();
 m.set(KEY,JSON.stringify({path:'/api/confirmations/r1/approve',body:'',q:{...Q,expires_at:Math.floor(Date.now()/1000)-1}}));
 const f=page(s);
 const {OwnerSignDialog}=await import('./components/OwnerSignDialog');
 await act(async()=>{view=create(<OwnerSignDialog/>);});
 await settle();
 expect(view!.toJSON()).toBeNull();
 expect(f).not.toHaveBeenCalled();
 expect(m.has(KEY)).toBe(false);
});
