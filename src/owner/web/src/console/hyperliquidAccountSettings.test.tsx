import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {beforeEach,describe,expect,it,vi} from 'vitest';
import {consoleCall} from '../api';
import {HyperliquidAccountSettings,actionsFor,buildAction,rowLine,signerLabel,walletTypedData,type AccountSettingsStatus,type MarketRow,type Presented,type ResultCard} from './HyperliquidAccountSettings';

const signer='0x'+'1'.repeat(40);
let connected:string|undefined=signer;
const signTypedDataAsync=vi.fn();
vi.mock('wagmi',()=>({useSignMessage:()=>({signMessageAsync:vi.fn()}),useAccount:()=>({address:connected,isConnected:!!connected}),useSignTypedData:()=>({signTypedDataAsync,isPending:false})}));
vi.mock('../api',async importOriginal=>({...await importOriginal<typeof import('../api')>(),consoleCall:vi.fn()}));
const call=consoleCall as unknown as ReturnType<typeof vi.fn>;
beforeEach(()=>{vi.clearAllMocks();connected=signer;});

const safe='0x'+'9'.repeat(40);
const eth:MarketRow={asset:1,coin:'ETH',market:'ETH-PERP',mode:'cross',leverage:20,setting:'Cross 20×',margin_used_usd:'229',position_open:true,max_leverage:50};
const btc:MarketRow={asset:0,coin:'BTC',market:'BTC-PERP',mode:'isolated',leverage:10,setting:'Isolated 10×',margin_used_usd:null,position_open:false,max_leverage:40};
const status=(over:Partial<AccountSettingsStatus>={}):AccountSettingsStatus=>({route:'hyperliquid_account_settings',safe:'hyper',safe_address:safe,chain:'hyperevm',chain_id:999,mandate_cap:{line:'Your leverage limit: up to 3× your trading account\'s value',value:'3× your trading account\'s value'},valid_for_s:300,signers:[signer],signer_state:'registered',rows:[eth,btc],rows_state:'fresh',agent_orders_paused:true,agent_orders_paused_line:'Agent orders paused: a market is isolated and a leverage limit is set.',summary:'Each row is the exchange\'s margin setting for that market; your leverage limit above is a separate limit on what your agent may do.',...over});
const presented=():Presented=>({stage:'presented',presentation_id:'show_abc_1',valid_for_s:300,card:{headline:'Set ETH-PERP to cross 2×.',rows:{safe:'hyper · HyperEVM',market:'ETH-PERP',setting:'Cross 20× → Cross 2×',signers:[signer],valid_for:'Valid for 5 minutes'},consequence:"This changes how much margin Hyperliquid requires and where liquidation sits for ETH-PERP. This does not change what your agent may do: your leverage limit of 3× your trading account's value still applies.",agent_orders_paused:false},message_to_sign:'0x'+'ab'.repeat(32),typed_data:{types:{EIP712Domain:[{name:'name',type:'string'}],Agent:[{name:'source',type:'string'},{name:'connectionId',type:'bytes32'}]},primaryType:'Agent',domain:{name:'Exchange',version:'1',chainId:1337,verifyingContract:'0x'+'0'.repeat(40)},message:{source:'a',connectionId:'0x'+'cd'.repeat(32)}},signing:{kind:'eip712',cast_command:"cast wallet sign --data '{}'",wallet_prompt:'eth_signTypedData_v4',etherscan_supported:false,note:'This request looks different from a mandate signature: it is a structured Hyperliquid message, so your wallet shows fields instead of a text digest. A plain text-message signature can\'t be used.'},technical:{action:{action:'set_leverage',asset:1,cross:true,leverage:2},nonce:1700000000000,connection_id:'0x'+'cd'.repeat(32)}});
const card=(state:string,headline:string,sentence:string,primary:string):ResultCard=>({state,headline,sentence,primary,summary:`${headline} ${sentence}`,technical:{response:{status:'err',response:'raw text'}}});
const flat=(r:ReactTestRenderer)=>JSON.stringify(r.toJSON());
async function mount(first:AccountSettingsStatus){call.mockResolvedValueOnce(first);let r!:ReactTestRenderer;await act(async()=>{r=create(<HyperliquidAccountSettings safe="hyper" safeAddress={safe} chainId={999}/>);});return r;}
const click=async(r:ReactTestRenderer,label:string)=>{const node=r.root.findAll(n=>n.type==='button'&&n.children.join('')===label)[0];expect(node,label).toBeTruthy();await act(async()=>{node.props.onClick();});};

describe('Spec 3 models',()=>{
 it('renders the row line with margin, keeps isolated rows plain (the pause is one caption), and offers the right actions',()=>{
  expect(rowLine(eth)).toBe('ETH-PERP · Cross 20× · Margin $229.00');
  expect(rowLine(btc)).toBe('BTC-PERP · Isolated 10×');
  expect(signerLabel(signer,[{address:signer,name:'dialectic-safe'}])).toBe(`dialectic-safe ${signer}`);
  expect(signerLabel(signer)).toBe(signer);
  expect(actionsFor(eth).map(a=>a.id)).toEqual(['set_leverage','switch_to_isolated']);
  expect(actionsFor({...btc,position_open:true}).map(a=>a.id)).toEqual(['set_leverage','switch_to_cross','add_isolated_margin','remove_isolated_margin']);
  expect(buildAction(eth,'set_leverage',2,'')).toEqual({action:'set_leverage',asset:1,cross:true,leverage:2});
  expect(buildAction(eth,'switch_to_isolated',2,'')).toEqual({action:'switch_to_isolated',asset:1,leverage:20});
  expect(buildAction(btc,'add_isolated_margin',1,'50')).toEqual({action:'add_isolated_margin',asset:0,usdc:'50'});
 });
 it('hands the wallet the typed data without the EIP712Domain entry and with a bigint chain id',()=>{
  const t=walletTypedData(presented().typed_data);
  expect(Object.keys(t.types)).toEqual(['Agent']);expect(t.domain.chainId).toBe(1337n);expect(t.primaryType).toBe('Agent');
 });
});

describe('Spec 3 section',()=>{
 it('shows the mandate cap on its own line, separate from the exchange settings rows',async()=>{
  const r=await mount(status());
  const html=flat(r);
  expect(html).toContain("Your leverage limit: up to 3× your trading account's value");
  expect(html).toContain('ETH-PERP · Cross 20× · Margin $229.00');expect(html).toContain('BTC-PERP · Isolated 10×');
  expect(html).toContain('Agent orders paused: a market is isolated and a leverage limit is set.');expect(html).not.toContain('agent orders paused"');
  expect(html).not.toContain('Cross 20× equity');
  const unpaused=await mount(status({agent_orders_paused:false,agent_orders_paused_line:null}));
  expect(flat(unpaused)).not.toContain('Agent orders paused');
 });
 it('walks Change → Prepare → card with the verbatim consequence → Sign with your wallet → confirmed result, and keeps raw text behind Technical details',async()=>{
  const r=await mount(status());
  await click(r,'Change');
  expect(flat(r)).toContain('hl-action-edit');
  call.mockResolvedValueOnce(presented());
  await click(r,'Prepare');
  expect(call).toHaveBeenLastCalledWith('present_hyperliquid_account_action',{safe:'hyper',expected_safe:safe,expected_chain_id:999,action:{action:'set_leverage',asset:1,cross:true,leverage:20}});
  const html=flat(r);
  expect(html).toContain('hl-action-present');expect(html).toContain('Set ETH-PERP to cross 2×.');expect(html).toContain('Cross 20× → Cross 2×');expect(html).toContain('Valid for');
  expect(html).toContain("This does not change what your agent may do: your leverage limit of 3× your trading account's value still applies.");
  expect(html).toContain('Sign with your approval key');expect(html).toContain('Sign another way');expect(html).toContain('cast wallet sign --data');expect(html).not.toContain('etherscan.io');
  signTypedDataAsync.mockResolvedValueOnce('0x'+'ef'.repeat(65));
  call.mockResolvedValueOnce(card('confirmed','ETH-PERP is now cross 2×.','Hyperliquid reports the new setting.','Back to markets'));
  call.mockResolvedValueOnce(status({rows:[{...eth,leverage:2,setting:'Cross 2×'}]}));
  await click(r,'Sign with your approval key');
  expect(signTypedDataAsync).toHaveBeenCalledTimes(1);
  expect(call).toHaveBeenCalledWith('submit_hyperliquid_account_signature',{presentation_id:'show_abc_1',signature:'0x'+'ef'.repeat(65)});
  const done=flat(r);
  expect(done).toContain('ETH-PERP is now cross 2×.');expect(done).toContain('Hyperliquid reports the new setting.');expect(done).toContain('Back to markets');
  expect(done).not.toContain('raw text');expect(done).not.toContain('Technical details');
  expect((done.match(/"data-stop":"hl-action-confirmed"/g)??[]).length).toBe(1);
 });
 it('withholds the wallet button when the connected wallet is not the registered signer and offers the paste path',async()=>{
  connected='0x'+'2'.repeat(40);
  const r=await mount(status());
  await click(r,'Change');call.mockResolvedValueOnce(presented());await click(r,'Prepare');
  const html=flat(r);
  expect(html).not.toContain('Sign with your approval key');expect(html).toContain('Connect the registered approval key');expect(html).toContain(signer);expect(html).not.toContain('0x1111…1111');
  const input=r.root.findAll(n=>n.type==='input'&&n.props['aria-label']==='Signature')[0];
  await act(async()=>{input.props.onChange({target:{value:'0x'+'ab'.repeat(65)}});});
  call.mockResolvedValueOnce(card('wrong_kind','That signature is the wrong kind.',"This change needs a structured (typed-data) signature; a text-message signature can't be used. Sign it with your wallet's prompt or the command line.",'Prepare again'));
  await click(r,'Submit signature');
  const wrong=flat(r);
  expect(wrong).toContain('That signature is the wrong kind.');expect(wrong).toContain("a text-message signature can't be used");
  expect(r.root.findAll(n=>n.type==='button'&&n.props.className==='wz-primary').map(n=>n.children.join(''))).toEqual(['Prepare again']);
 });
 it('every error card shows one sentence and one primary, and the isolated switch card carries the paused sentence',async()=>{
  const cases:[string,string,string,string][]=[
   ['signer_not_registered',"This wallet isn't a Hyperliquid signer for this Safe yet.",'Register it first; it takes one owner approval.','Register a signer'],
   ['signer_mismatch',"That signature isn't from the registered signer.",`Sign with ${signer}, or register the wallet you used.`,'Try again'],
   ['expired','This request expired.',"Nothing was sent. Prepare it again; settings haven't changed.",'Prepare again'],
   ['rejected',"Hyperliquid didn't accept the change.","Nothing changed. Leverage above the market's maximum.",'Try again'],
   ['busy','Hyperliquid is busy right now.','Try again in a minute; nothing was sent.','Try again'],
   ['open_orders','Open orders are in the way.','Cancel ETH-PERP orders first, then switch the margin mode.','Open positions'],
   ['nonce','This signer was used from another app just now.','Prepare the change again; nothing was sent twice.','Prepare again'],
  ];
  for(const [state,headline,sentence,primary] of cases){
   const r=await mount(status());
   await click(r,'Change');
   call.mockResolvedValueOnce(card(state,headline,sentence,primary));
   await click(r,'Prepare');
   const html=flat(r);
   expect(html,state).toContain(headline);expect(html,state).toContain(sentence);
   expect(r.root.findAll(n=>n.type==='button'&&n.props.className==='wz-primary').map(n=>n.children.join('')),state).toEqual([primary]);
  }
  const r=await mount(status());
  await click(r,'Change');
  const iso=presented();iso.card={...iso.card,headline:'Switch ETH-PERP to isolated margin.',consequence:'While ETH-PERP is isolated, your agent cannot place new orders on it (the mandate only covers cross margin). Existing positions stay. Switch back to cross to let the agent trade it again.',agent_orders_paused:true};
  call.mockResolvedValueOnce(iso);
  await click(r,'Prepare');
  expect(flat(r)).toContain('your agent cannot place new orders on it (the mandate only covers cross margin)');
 });
 it('Register a signer hands off to the signer section instead of only closing the card',async()=>{
  const onRegisterSigner=vi.fn();
  call.mockResolvedValueOnce(status());let r!:ReactTestRenderer;await act(async()=>{r=create(<HyperliquidAccountSettings safe="hyper" safeAddress={safe} chainId={999} onRegisterSigner={onRegisterSigner}/>);});
  await click(r,'Change');
  call.mockResolvedValueOnce(card('signer_not_registered',"This wallet isn't a Hyperliquid signer for this Safe yet.",'Register it first; it takes one owner approval.','Register a signer'));
  await click(r,'Prepare');
  await click(r,'Register a signer');
  expect(onRegisterSigner).toHaveBeenCalledTimes(1);
  expect(flat(r)).not.toContain('hl-action-signer_not_registered');
 });
 it('a thrown error during Prepare shows one sentence with the raw text behind Technical details',async()=>{
  const r=await mount(status());
  await click(r,'Change');
  call.mockRejectedValueOnce(new Error('socket hang up'));
  await click(r,'Prepare');
  const html=flat(r);
  expect(html).toContain("That didn't go through. Nothing was sent.");
  expect(html).not.toContain('socket hang up');
 });
 it('a thrown error during Submit says the result could not be read and offers Check again, never "nothing was sent"',async()=>{
  const r=await mount(status());
  await click(r,'Change');call.mockResolvedValueOnce(presented());await click(r,'Prepare');
  signTypedDataAsync.mockResolvedValueOnce('0x'+'ef'.repeat(65));
  call.mockRejectedValueOnce(new Error('read-back timed out'));
  await click(r,'Sign with your approval key');
  const html=flat(r);
  expect(html).toContain("The result couldn't be read. Check again before signing again.");expect(html).not.toContain('Nothing was sent');
  expect(html).not.toContain('read-back timed out');
  call.mockResolvedValueOnce(status());
  await click(r,'Check again');
  expect(call).toHaveBeenLastCalledWith('get_hyperliquid_account_settings',{safe:'hyper',expected_safe:safe,expected_chain_id:999});
 });
 it('busy and unavailable reads say so and the section is hidden off HyperEVM',async()=>{
  const busy=await mount(status({rows:[],rows_state:'busy'}));
  expect(flat(busy)).toContain('Hyperliquid is busy right now. Try again in a minute; nothing was sent.');
  let off!:ReactTestRenderer;await act(async()=>{off=create(<HyperliquidAccountSettings safe="base" safeAddress={safe} chainId={8453}/>);});
  expect(off.toJSON()).toBeNull();
 });
});
