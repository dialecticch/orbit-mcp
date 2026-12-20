// A refusal Orbit types (`data.code`) reaches the page through consoleCall, which puts the server's answer on
// `err.body`. These tests answer at the transport with Orbit's real 400 body, so the error has exactly the shape
// consoleCall gives it, and check that the page's own words for each code show, never "Try again in a moment".
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it} from 'vitest';
import {setTransport} from '../transport';
import {installPackage,type PackageRow} from './PackagesPanel';
import {PortfolioPage,PORTFOLIO_NOT_YET} from './PortfolioPage';

const refuse=(error:string,data:Record<string,unknown>)=>async()=>new Response(JSON.stringify({error,data}),{status:400,headers:{'Content-Type':'application/json'}});
let view:ReactTestRenderer|undefined;
beforeEach(()=>{try{localStorage.clear();sessionStorage.clear();}catch{/* no storage in this runner */}});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;setTransport(null);});

const row=(tier:string):PackageRow=>({package_id:'dialectic/example',name:'Example',curator:{id:'dialectic'},access_min_tier:tier,requires_paid_entitlement:false} as unknown as PackageRow);
const install=async(code:string,error:string,tier='pro')=>{
 setTransport(refuse(error,{code}));
 const out=await installPackage({p:row(tier),safe:'example-safe',chainId:999});
 if(out.kind!=='failed')throw new Error(`expected a failed install, got ${out.kind}`);
 return out.trouble;
};

it('plan_required: the plan it needs and where to get it, not "Try again in a moment"',async()=>{
 const t=await install('plan_required','REFUSED: `dialectic/example` was not installed — it needs the pro plan.');
 expect(t.code).toBe('plan_required');
 expect(t.headline).toBe('Needs the Pro plan.');
 expect(t.sentence).toBe('Review a plan on your Subscription page, then come back here.');
});

it('plan_unreadable: the plan could not be checked, and the step that answers it',async()=>{
 const t=await install('plan_unreadable','REFUSED: the plan could not be read.');
 expect(t.code).toBe('plan_unreadable');
 expect(t.headline).toBe('Your plan couldn’t be checked.');
 expect(t.sentence).toBe('Refresh Subscription, then try again.');
});

it('credential_setup_required: package access is not set up, with its own step',async()=>{
 const t=await install('credential_setup_required','This network has no key issuance. This install requested no payment.','basic');
 expect(t.code).toBe('credential_setup_required');
 expect(t.headline).toBe('Package access isn’t set up for this wallet.');
 expect(t.sentence).toBe('A one-time credential unlocks package data. It’s set up on Base.');
});

it('chain_retired: not available on this network, in Orbit’s own sentence',async()=>{
 const t=await install('chain_retired','This network is no longer supported.','basic');
 expect(t.code).toBe('chain_retired');
 expect(t.headline).toBe('Not available on this network.');
 expect(t.sentence).toBe('This network is no longer supported.');
});

it('an untyped failure keeps the general words',async()=>{
 setTransport(async()=>new Response(JSON.stringify({error:'Something broke.'}),{status:500,headers:{'Content-Type':'application/json'}}));
 const out=await installPackage({p:row('basic'),safe:'example-safe',chainId:999});
 expect(out.kind).toBe('failed');
 if(out.kind==='failed'){expect(out.trouble.code).toBeUndefined();expect(out.trouble.headline).toBe('The package could not be installed.');}
});

it('portfolio: module still waiting in the setup approval shows Orbit’s sentence as not yet',async()=>{
 const SENTENCE='Your balances show here once you approve your setup.';
 setTransport(refuse(SENTENCE,{code:PORTFOLIO_NOT_YET}));
 await act(async()=>{view=create(<PortfolioPage/>);});
 const text=JSON.stringify(view!.toJSON());
 expect(text).toContain(SENTENCE);
 expect(text).not.toContain('Couldn’t load your portfolio just now.');
});
