// A refused review shows Orbit's own words after a wrong wallet or an expired confirmation; a
// cancelled confirmation shows nothing new; anything else keeps the fixed line.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
const decide=vi.hoisted(()=>vi.fn());
vi.mock('../api',()=>({decideReview:decide,resetLossLimit:vi.fn()}));
import {DECIDE_FAILED,ReviewActions} from './NeedsYouList';

let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;decide.mockReset();});
const refused=(status:number,body:unknown)=>Object.assign(new Error('x'),{status,body});
async function press(err:unknown){
 decide.mockRejectedValue(err);
 await act(async()=>{view=create(<ReviewActions item={{review:{id:'r1'}} as never} onDone={vi.fn()}/>);});
 const approve=view!.root.findAllByType('button').find(b=>b.children.join('')==='Approve')!;
 await act(async()=>{approve.props.onClick();});
 for(let i=0;i<3;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});
 return view!.root.findAll(n=>n.props.role==='alert').map(n=>n.children.join(''));
}

it('a signature Orbit refused shows Orbit’s words',async()=>{
 const words='That signature isn’t from a wallet that controls your Safe, or it was made for a different change. Nothing was changed.';
 expect(await press(refused(403,{code:'owner_signature_invalid',error:words}))).toEqual([words]);
});
it('a cancelled confirmation shows nothing new',async()=>{
 expect(await press(refused(403,{code:'owner_signature_required',error:'Confirm this with your wallet to continue. Nothing was changed.'}))).toEqual([]);
});
it('a failure without Orbit’s words keeps the fixed line',async()=>{
 expect(await press(new TypeError('Failed to fetch'))).toEqual([DECIDE_FAILED]);
 await act(async()=>view?.unmount());
 expect(await press(refused(500,{error:'internal'}))).toEqual([DECIDE_FAILED]);
});
