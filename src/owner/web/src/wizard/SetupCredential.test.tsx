import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {SetupCredential} from './SetupCredential';
import {consoleCall} from '../api';
import type {LiveSetupContext,SetupContext} from './setupIntegration';
vi.mock('../api',()=>({consoleCall:vi.fn()}));
// The access key is free and set up silently. No price, no Pay button, no approval.
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.resetAllMocks();vi.useRealTimers();});
const identity={safe:'base-safe',expected_safe:'0x'+'2'.repeat(40),expected_chain_id:8453};
const context:SetupContext={chain:'base',chainId:8453,destination:{chain:'base',chainId:8453,safe:identity.safe,address:identity.expected_safe}};
const live=()=>({checkRequestStatus:vi.fn()} as unknown as LiveSetupContext);
const text=()=>JSON.stringify(view!.toJSON());
/** What the owner reads: the text nodes only, never attributes. */
const visible=()=>view!.root.findAll(n=>typeof n.type==='string').flatMap(n=>n.children.filter(c=>typeof c==='string')).join(' ');
const PROVISIONAL='Your access key is ready. It finishes activating by itself once your Orbit wallet is set up; there’s nothing to do.';
const mount=async(state=live())=>{await act(async()=>{view=create(<SetupCredential context={context} live={state}/>);});await act(async()=>{for(let i=0;i<4;i++)await Promise.resolve();});return state;};

it('setup_has_no_fee_step: the key is set up by itself, with no price, Pay button or approval',async()=>{
 vi.mocked(consoleCall).mockResolvedValue({identity,status:'complete',credential_available:true,key_state:'confirmed',owner_words:'Your access key is ready.'});
 const state=await mount();
 // One call, straight to the free mint; never a quote to approve.
 expect(consoleCall).toHaveBeenCalledTimes(1);
 expect(consoleCall).toHaveBeenCalledWith('acquire_credential',identity);
 expect(state.checkRequestStatus).toHaveBeenCalledOnce();
 const t=visible();
 expect(t).toContain('Setting up your Orbit wallet.');
 for(const gone of ['Pay','WETH','ETH','price','Price','payment','approve','fee'])expect(t).not.toContain(gone);
 expect(view!.root.findAllByType('button')).toHaveLength(0);
 expect(view!.root.findAllByType('input')).toHaveLength(0);
});

it('provisional_key_state_shown_plainly: a provisional key reads as ready, in plain words',async()=>{
 vi.mocked(consoleCall).mockResolvedValue({identity,status:'complete',credential_available:true,key_state:'provisional',owner_words:PROVISIONAL});
 await mount();
 const t=visible();
 expect(t).toContain(PROVISIONAL);
 for(const technical of ['provisional','curator','module','x402'])expect(t.toLowerCase()).not.toContain(technical);
});

it('an old service still asking for payment says to update Orbit, with one Check again',async()=>{
 const words='Orbit couldn’t get its free access key: the service still asks for the old payment, which this version of Orbit no longer makes. Nothing was charged. Update Orbit, then try again.';
 vi.mocked(consoleCall).mockResolvedValue({identity,status:'update_needed',credential_available:false,owner_words:words});
 const state=await mount();
 expect(text()).toContain('Update Orbit, then try again.');
 expect(state.checkRequestStatus).not.toHaveBeenCalled();
 const buttons=view!.root.findAllByType('button');
 expect(buttons.map(b=>String(b.children[0]))).toContain('Check again');
 expect(text()).not.toContain('Pay ');
});

it('a country refusal shows Orbit’s sentence alone, with nothing to try again',async()=>{
 // The wallet exists at this step, so Orbit sends the sentence for a wallet that exists.
 const words='Orbit isn’t available in the country you’re connecting from, so setup can’t continue. Your wallet is yours and keeps working without Orbit. Orbit charged you nothing; network fees already paid can’t be returned. If you live elsewhere and are travelling, continue once you’re home.';
 vi.mocked(consoleCall).mockResolvedValue({identity,status:'country_not_supported',credential_available:false,owner_words:words});
 const state=await mount();
 expect(view!.root.findByProps({role:'alert'}).children.join('')).toBe(words);
 expect(view!.root.findAllByType('button')).toHaveLength(0);
 expect(state.checkRequestStatus).not.toHaveBeenCalled();
 expect(consoleCall).toHaveBeenCalledTimes(1);
});

it('a short wait is tried again once by itself before anything is shown',async()=>{
 vi.useFakeTimers();
 vi.mocked(consoleCall)
  .mockResolvedValueOnce({identity,status:'waiting',credential_available:false,owner_words:'Orbit couldn’t reach the service for its access key. Nothing was charged; try again shortly.'})
  .mockResolvedValueOnce({identity,status:'complete',credential_available:true,key_state:'confirmed',owner_words:'Your access key is ready.'});
 const state=await mount();
 expect(text()).toContain('Setting up your Orbit wallet.');
 await act(async()=>{vi.advanceTimersByTime(5100);});
 await act(async()=>{for(let i=0;i<4;i++)await Promise.resolve();});
 expect(consoleCall).toHaveBeenCalledTimes(2);
 expect(state.checkRequestStatus).toHaveBeenCalledOnce();
});

it('an answer for another wallet is never taken as this one’s key',async()=>{
 vi.mocked(consoleCall).mockResolvedValue({identity:{...identity,safe:'other'},status:'complete',credential_available:true});
 const state=await mount();
 expect(state.checkRequestStatus).not.toHaveBeenCalled();
 expect(text()).toContain('Nothing was charged');
});

const RESIDENCE_LINK='https://feed.dialectic.com/residence/rt_PAGE2345';
const RESIDENCE_WORDS=`Orbit's catalog can't confirm where you are, because your agent runs on a computer in the US. Open this link on your own phone or computer to confirm your country: ${RESIDENCE_LINK}`;
const refusal=(data:unknown)=>Object.assign(new Error('refused'),{status:422,body:{error:'refused',data}});

it.each(['residence_check_needed','residence_check_pending'])('%s: Orbit’s sentence with its link as a link, and Check again asks once more',async code=>{
 vi.mocked(consoleCall).mockRejectedValueOnce(refusal({code,link:RESIDENCE_LINK,owner_words:RESIDENCE_WORDS,next:'…'}))
  .mockResolvedValueOnce({identity,status:'complete',credential_available:true,key_state:'confirmed',owner_words:'Your access key is ready.'});
 const state=await mount();
 expect(visible()).toContain('Open this link on your own phone or computer to confirm your country:');
 const link=view!.root.findByType('a');
 expect(link.props.href).toBe(RESIDENCE_LINK);
 expect(link.children.join('')).toBe(RESIDENCE_LINK);
 expect(state.checkRequestStatus).not.toHaveBeenCalled();
 const again=view!.root.findAllByType('button').find(b=>String(b.children[0])==='Check again')!;
 await act(async()=>again.props.onClick());
 await act(async()=>{for(let i=0;i<4;i++)await Promise.resolve();});
 expect(consoleCall).toHaveBeenCalledTimes(2);
 expect(state.checkRequestStatus).toHaveBeenCalledOnce();
});

it('a residence refusal with another link never shows it as a link',async()=>{
 vi.mocked(consoleCall).mockRejectedValueOnce(refusal({code:'residence_check_needed',link:'https://evil.example/r',owner_words:'Open this link: https://evil.example/r'}));
 await mount();
 expect(view!.root.findAllByType('a')).toHaveLength(0);
});
