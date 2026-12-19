// Owner, 18 Dec: Orbit's Hyperliquid key on the first screen. The alert and the notice carry the same answers as the
// wallet's Hyperliquid settings (same calls, same wallet confirmation); a stopped key with no alert keeps its Open button.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import type {NeedItem} from '../api';
import {hyperliquidNoticeSeen,hyperliquidResume,hyperliquidSelfTrading} from '../api';
import {NeedsYouCard} from './NeedsYouCard';
import {HL_FAILED,HL_SELF_TRADING_LINE,HL_WRONG_KEY,NeedsYouList} from './NeedsYouList';

vi.mock('../api',async original=>({...await original<typeof import('../api')>(),hyperliquidResume:vi.fn(),hyperliquidSelfTrading:vi.fn(),hyperliquidNoticeSeen:vi.fn()}));

const SAFE='0x'+'ab'.repeat(20);
const item=(id:string,over:Partial<NeedItem>={}):NeedItem=>({id,kind:'notice',title:'T',detail:'D',network:'hyperevm',since:1,review:null,proposal_id:null,reset_safe:null,batch:null,open:'hyperliquid',open_safe:'hl-safe',technical:{safe:SAFE},...over} as NeedItem);
const orders=item(`hyperliquid-orders:${SAFE}`,{title:'Orders on your Hyperliquid account that Orbit didn\'t send'});
const notice=item(`hyperliquid-notice:${SAFE}`);
const stopped=item(`hyperliquid-stopped:${SAFE}`,{title:'Orbit has stopped using its Hyperliquid key for this wallet',technical:{safe:SAFE,stop:'stopped'}});
let view:ReactTestRenderer|undefined;
const labels=()=>view!.root.findAllByType('button').map(b=>[b.props.children].flat().join(''));
const words=()=>JSON.stringify(view!.toJSON());
const click=async(label:string)=>{const b=view!.root.findAllByType('button').find(x=>[x.props.children].flat().join('')===label);if(!b)throw new Error(`no ${label}: ${labels().join(' | ')}`);await act(async()=>{b.props.onClick();for(let i=0;i<6;i++)await Promise.resolve();});};
beforeEach(()=>{vi.mocked(hyperliquidResume).mockReset();vi.mocked(hyperliquidSelfTrading).mockReset();vi.mocked(hyperliquidNoticeSeen).mockReset();});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;});
const card=async(items:NeedItem[],onPage=vi.fn(),onChanged=vi.fn())=>{await act(async()=>{view=create(<NeedsYouCard server={items} page={[]} onPage={onPage} onChanged={onChanged}/>);});return {onPage,onChanged};};

it('the alert answers on the first screen: I placed these resumes, with the wallet confirmation the settings use',async()=>{
 vi.mocked(hyperliquidResume).mockResolvedValue({ok:true,sentence:'Orbit uses its key again.'});
 const {onChanged}=await card([orders]);
 expect(labels()).toEqual(expect.arrayContaining(['I placed these','I also trade this account myself','Open Hyperliquid']));
 expect(words()).toContain(HL_SELF_TRADING_LINE);
 await click('I placed these');
 expect(hyperliquidResume).toHaveBeenCalledWith('hl-safe');
 expect(words()).toContain('Orbit uses its key again.');
 expect(onChanged).toHaveBeenCalled();
});

it('I also trade this account myself turns self-trading on for that wallet',async()=>{
 vi.mocked(hyperliquidSelfTrading).mockResolvedValue({ok:true,sentence:'You also trade this account.'});
 await card([orders]);
 await click('I also trade this account myself');
 expect(hyperliquidSelfTrading).toHaveBeenCalledWith('hl-safe',true);
 expect(hyperliquidResume).not.toHaveBeenCalled();
});

it('the notice has Got it',async()=>{
 vi.mocked(hyperliquidNoticeSeen).mockResolvedValue({ok:true,sentence:'Noted.'});
 await card([notice]);
 expect(labels()).not.toContain('I placed these');
 await click('Got it');
 expect(hyperliquidNoticeSeen).toHaveBeenCalledWith('hl-safe');
});

it('a stopped key with no alert keeps only its Open button, which opens that wallet\'s Hyperliquid settings',async()=>{
 const {onPage}=await card([stopped]);
 expect(labels()).not.toContain('I placed these');
 expect(labels()).not.toContain('Let Orbit use it again');
 await click('Open Hyperliquid');
 expect(onPage).toHaveBeenCalledWith({kind:'open',to:'hyperliquid',safe:'hl-safe'});
 expect(hyperliquidResume).not.toHaveBeenCalled();
});

it('a confirmation from another wallet says so, and nothing changed',async()=>{
 vi.mocked(hyperliquidResume).mockRejectedValue(Object.assign(new Error('403'),{status:403,body:{code:'owner_signature_invalid',error:'x'}}));
 await card([orders]);
 await click('I placed these');
 expect(words()).toContain(HL_WRONG_KEY);
});

it('a cancelled confirmation shows nothing new; any other failure the fixed line',async()=>{
 vi.mocked(hyperliquidResume).mockRejectedValueOnce(Object.assign(new Error('403'),{status:403,body:{code:'owner_signature_required'}})).mockRejectedValueOnce(new Error('network'));
 await card([orders]);
 await click('I placed these');
 expect(words()).not.toContain(HL_FAILED);
 expect(words()).not.toContain(HL_WRONG_KEY);
 await click('I placed these');
 expect(words()).toContain(HL_FAILED);
});

it('the needs-you list carries the same answers',async()=>{
 vi.mocked(hyperliquidResume).mockResolvedValue({ok:true,sentence:'ok'});
 await act(async()=>{view=create(<NeedsYouList server={[orders,stopped]} page={[]} onPage={vi.fn()} onChanged={vi.fn()}/>);});
 expect(labels().filter(l=>l==='I placed these')).toHaveLength(1);
 expect(labels().filter(l=>l==='Open Hyperliquid')).toHaveLength(2);
});
