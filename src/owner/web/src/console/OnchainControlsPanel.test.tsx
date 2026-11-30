import {beforeEach,describe,expect,it,vi} from 'vitest';
import {renderToStaticMarkup} from 'react-dom/server';
import {decodeFunctionData,parseAbi} from 'viem';
import {getModuleSettings,moduleSettingsAction} from '../api';
import {ScopedOperation} from './scopedOperation';
import type {SafeScope} from './ownerNavigation';
import {OnchainControlsPanel,ControlFields,unboundedNote,ControlReviewPanel,controlInteger,validateControlEdit,expectedControlState,controlValue,displayControl,snapshotMatches,controlSelection,prepareControl,inspectControls,validateControlReview,validateControlExport,validateControlObservation,controlCalldata,type ControlSnapshot,type ControlEdit,type ControlReview,type ControlExport,type ControlObservation} from './OnchainControlsPanel';
vi.mock('../api',()=>({getModuleSettings:vi.fn(),moduleSettingsAction:vi.fn()}));
const address=(n:string)=>'0x'+n.repeat(40),hash='0x'+'a'.repeat(64);
const scope:SafeScope={safe:'alpha',chain:'base',chainId:8453,address:address('1')};
const other={...scope,safe:'beta',address:address('2')};
function snapshot():ControlSnapshot{return {machine:scope.safe,chain:scope.chain,chain_id:scope.chainId,safe:scope.address,module:address('3'),block:123,inventory_complete:false,inventory_note:'Active-feed inventory from the deployment block and current routes',state:{module_code_hash:hash,owners:[address('4')],threshold:'1',root:hash,mode:1,accounting_currency:address('5'),feeds:{},feed_thresholds_seconds:{},swappers:{},controls:{values:{position_increase_loss_bps:'0',position_decrease_loss_bps:'100',swap_loss_bps:null,instruction_cooldown_seconds:'60',swap_cooldown_seconds:'0',bridge_cooldown_seconds:'120'},bridge_loss_bps:{'2':'100','9':null},bridge_recipients:[{destination_chain_id:'1',recipient:address('6'),allowed:true},{destination_chain_id:'42161',recipient:address('7'),allowed:null}]}}};}
const edit:ControlEdit={kind:'set_control',field:'position_increase_loss_bps',value:'150'};
function review(value:ControlEdit=edit,base=snapshot()):ControlReview{return {id:'a'.repeat(64),created_at:10,edit:value,selection:controlSelection(base),before:base,after:expectedControlState(base.state,value),warnings:['Existing permissions remain active until owner execution.'],affected_known_tokens:[]};}
function exported(r=review()):ControlExport{return {review_id:r.id,status:'simulated_awaiting_owner_execution',tx_builder_json:{chainId:'8453',meta:{createdFromSafeAddress:scope.address},transactions:[{to:r.before.module,value:'0',data:controlCalldata(r.edit)}]}};}
beforeEach(()=>vi.clearAllMocks());
describe('on-chain control values and exact review',()=>{
 it('keeps canonical uint256 seconds and bps limits exact without JavaScript rounding',()=>{for(const n of ['0','10000'])expect(controlInteger(n,true)).toBe(n);const max=((1n<<256n)-1n).toString();expect(controlInteger(max)).toBe(max);for(const n of ['-1','1.5','1e3','00',' 1','10001'])expect(()=>controlInteger(n,true)).toThrow();expect(()=>controlInteger((1n<<256n).toString())).toThrow();});
 it('validates bridge ids and exact nonzero destination/recipient permission shape',()=>{validateControlEdit({kind:'set_bridge_loss',id:0,bps:10000});validateControlEdit({kind:'set_bridge_recipient',destination_chain_id:'9007199254740993',recipient:address('8'),allowed:true});for(const bad of [{kind:'set_bridge_loss',id:65536,bps:1},{kind:'set_bridge_loss',id:1,bps:10001},{kind:'set_bridge_recipient',destination_chain_id:'0',recipient:address('8'),allowed:true},{kind:'set_bridge_recipient',destination_chain_id:'1',recipient:address('0'),allowed:true},{kind:'set_control',field:'mode',value:'1'}])expect(()=>validateControlEdit(bad as ControlEdit)).toThrow();});
 it('does not treat an unknown getter as zero, and preserves all unrelated authority and state',()=>{const base=snapshot();expect(controlValue(edit,base.state)).toBe('0');expect(()=>expectedControlState(base.state,{kind:'set_control',field:'swap_loss_bps',value:'100'})).toThrow('Unknown');const after=expectedControlState(base.state,edit);expect(after.controls?.values.position_increase_loss_bps).toBe('150');expect(base.state.controls?.values.position_increase_loss_bps).toBe('0');expect(after.module_code_hash).toBe(base.state.module_code_hash);expect(after.owners).toEqual(base.state.owners);expect(after.threshold).toBe('1');expect(after.root).toBe(base.state.root);expect(()=>expectedControlState(after,edit)).toThrow('already active');});
 it('displays bps as an exact percentage and explicitly identifies zero cooldown',()=>{expect(displayControl(edit,snapshot().state)).toBe('0 %');const r=review();expect(displayControl(edit,r.after)).toBe('1.5 %');expect(displayControl({kind:'set_control',field:'swap_loss_bps',value:'1'},snapshot().state)).toBe('Unavailable');expect(displayControl({kind:'set_control',field:'swap_cooldown_seconds',value:'1'},snapshot().state)).toBe('0 s · no wait');});
 it('binds the full Safe/chain/module and rejects hidden changes or a stale expected base',()=>{expect(snapshotMatches(snapshot(),scope)).toBe(true);for(const changes of [{machine:'beta'},{chain:'mainnet'},{chain_id:1},{safe:other.address},{module:address('0')}])expect(snapshotMatches({...snapshot(),...changes},scope)).toBe(false);const r=review();expect(validateControlReview(r,scope,{base:snapshot(),edit})).toBe(r);expect(()=>validateControlReview(r,other)).toThrow();expect(()=>validateControlReview({...r,after:{...r.after,mode:2}},scope)).toThrow('additional');expect(()=>validateControlReview(r,scope,{base:{...snapshot(),state:{...snapshot().state,threshold:'2'}},edit})).toThrow('baseline');});
 it('uses the exact existing prepare DTO and never serializes expected base as a reduced projection',async()=>{const base=snapshot(),r=review(edit,base);vi.mocked(moduleSettingsAction).mockResolvedValue(r);expect(await prepareControl(scope,base,edit)).toEqual(r);expect(moduleSettingsAction).toHaveBeenCalledExactlyOnceWith(scope.safe,{action:'prepare',edit,selection:controlSelection(base),expected_base:base});const sent=vi.mocked(moduleSettingsAction).mock.calls[0][1] as {expected_base:ControlSnapshot};expect(sent.expected_base.state.module_code_hash).toBe(hash);expect(sent.expected_base.state.owners).toEqual([address('4')]);});
 it('checks the exact recipient allowance before an add or removal, including an unknown refusal',async()=>{const base=snapshot();const selection={bridge_recipients:[{destination_chain_id:'1',recipient:address('6')}]};vi.mocked(moduleSettingsAction).mockResolvedValue(base);expect(await inspectControls(scope,base,selection)).toEqual(base);expect(moduleSettingsAction).toHaveBeenCalledExactlyOnceWith(scope.safe,{action:'inspect',selection});const remove:ControlEdit={kind:'set_bridge_recipient',...selection.bridge_recipients[0],allowed:false};expect(controlValue(remove,expectedControlState(base.state,remove))).toBe(false);expect(()=>expectedControlState(base.state,{...remove,destination_chain_id:'42161',recipient:address('7')})).toThrow('Unknown');});
 it('ignores delayed old-scope preparation and does not dispatch after invalidation',async()=>{const operation=new ScopedOperation();operation.select('alpha');const ticket=operation.begin()!;let resolve!:(r:ControlReview)=>void;vi.mocked(moduleSettingsAction).mockReturnValue(new Promise(r=>resolve=r));const action=prepareControl(scope,snapshot(),edit,()=>operation.valid(ticket));operation.select('beta');resolve(review());await expect(action).rejects.toThrow('context changed');vi.clearAllMocks();await expect(prepareControl(scope,snapshot(),edit,()=>operation.valid(ticket))).rejects.toThrow('context changed');expect(moduleSettingsAction).not.toHaveBeenCalled();});
});
describe('simulated export and current-state observations',()=>{
 it('encodes actual setters, including a uint256 destination beyond safe integer range',()=>{const recipient:ControlEdit={kind:'set_bridge_recipient',destination_chain_id:'9007199254740993',recipient:address('8'),allowed:true};const decoded=decodeFunctionData({abi:parseAbi(['function addRecipient(uint256,address)']),data:controlCalldata(recipient) as `0x${string}`});expect(decoded.functionName).toBe('addRecipient');expect(decoded.args?.[0]).toBe(9007199254740993n);expect(controlCalldata({...recipient,allowed:false}).slice(0,10)).not.toBe(controlCalldata(recipient).slice(0,10));});
 it('exports only one exact reviewed setter to this Safe/module with zero native value',()=>{const r=review();expect(validateControlExport(exported(r),r,scope)).toEqual(exported(r));for(const alter of [(e:ControlExport)=>e.review_id='b'.repeat(64),(e:ControlExport)=>e.status='unverified',(e:ControlExport)=>e.tx_builder_json.chainId='1',(e:ControlExport)=>e.tx_builder_json.meta.createdFromSafeAddress=other.address,(e:ControlExport)=>e.tx_builder_json.transactions[0].to=address('9'),(e:ControlExport)=>e.tx_builder_json.transactions[0].value='1',(e:ControlExport)=>e.tx_builder_json.transactions[0].data=controlCalldata({...edit,value:'151'}),(e:ControlExport)=>e.tx_builder_json.transactions.push({...e.tx_builder_json.transactions[0]})]){const e=exported(r);alter(e);expect(()=>validateControlExport(e,r,scope)).toThrow('exact reviewed');}});
 it('requires current state equality for observed_active and never substitutes a foreign scope',()=>{const r=review(),active:ControlObservation={review_id:r.id,status:'observed_active',current:{...r.before,state:r.after}};expect(validateControlObservation(active,r,scope)).toBe(active);expect(()=>validateControlObservation({...active,current:r.before},r,scope)).toThrow('observation');expect(()=>validateControlObservation({...active,current:{...active.current,safe:other.address}},r,scope)).toThrow('another wallet');expect(()=>validateControlObservation({...active,status:'execution_confirmed'} as unknown as ControlObservation,r,scope)).toThrow('another review');});
});
describe('approved minimal controls presentation',()=>{
 it('shows all six controls, inspected bridge values, exact recipient scope and unknown states',()=>{const onStage=vi.fn(),onInspectBridge=vi.fn();const html=renderToStaticMarkup(<ControlFields snapshot={snapshot()} onStage={onStage} onInspectBridge={onInspectBridge}/>);for(const text of ['Max loss when increasing a position','Max loss when decreasing a position','Max loss on a swap','Wait between repeated instructions','Wait between swaps','Wait between bridge transfers','Bridge 2 max loss','Destination: Ethereum',address('6'),'Status unavailable','Only configured and explicitly inspected bridge recipients are included.'])expect(html).toContain(text);expect(html).toMatch(/disabled="" aria-label="Edit max loss on a swap"/);expect(html).toContain('0 s · no wait');expect(html).not.toContain('Active-feed inventory');expect(html).not.toContain('Signed');expect(onStage).not.toHaveBeenCalled();expect(onInspectBridge).not.toHaveBeenCalled();});
 it('keeps staged values beside active values and isolates initial panel read state',()=>{const html=renderToStaticMarkup(<ControlFields snapshot={snapshot()} pending={[review()]} onStage={vi.fn()} onInspectBridge={vi.fn()}/>);expect(html).toContain('0 %');expect(html).toContain('Pending: 1.5 %');const initial=renderToStaticMarkup(<OnchainControlsPanel scope={scope}/>);expect(initial).toContain('Reading the limits');expect(getModuleSettings).not.toHaveBeenCalled();expect(moduleSettingsAction).not.toHaveBeenCalled();});
 it('shows exact review before/after and blocks a foreign review without auto export or confirm',()=>{const r=review(),html=renderToStaticMarkup(<ControlReviewPanel scope={scope} review={r} onObserved={vi.fn()}/>);expect(html).toContain('1.5 %');expect(html).toContain('0 %');expect(html).toContain('Simulate and download wallet transaction');expect(html).not.toContain('checkbox');const foreign=renderToStaticMarkup(<ControlReviewPanel scope={other} review={r} onObserved={vi.fn()}/>);expect(foreign).toContain('belongs to another wallet');expect(foreign).toMatch(/<button[^>]*disabled=""[^>]*>Simulate and download/);expect(moduleSettingsAction).not.toHaveBeenCalled();});
});

// A bridge recipient names its network, and the owner picks the destination from the networks Orbit knows,
// never types a chain id.
// A position loss limit of 100% or more limits nothing.
describe('a loss limit of 100% or more',()=>{
 it('says so in plain words for deposits and withdrawals, and only there',()=>{
  const full='Your loss limit for deposits is 100% or more, so your wallet doesn\'t limit losses on it.';
  expect(unboundedNote('position_increase_loss_bps','10000')).toBe(full);
  expect(unboundedNote('position_decrease_loss_bps','12000')).toContain('withdrawals is 100% or more');
  expect(unboundedNote('position_increase_loss_bps','9999')).toBeNull();
  expect(unboundedNote('swap_loss_bps','10000')).toBeNull();
  expect(unboundedNote('position_increase_loss_bps',null)).toBeNull();
  const s=snapshot();s.state.controls!.values.position_increase_loss_bps='10000';
  const html=renderToStaticMarkup(<ControlFields snapshot={s} onStage={vi.fn()} onInspectBridge={vi.fn()}/>);
  expect(html).toContain('Your loss limit for deposits is 100% or more');
 });
});

describe('bridge recipient networks',()=>{
 it('adds a recipient through a network picker and reviews it by name',async()=>{
  const {act,create}=await import('react-test-renderer');
  const onStage=vi.fn(async()=>true);
  let view=create(<div/>);
  await act(async()=>{view=create(<ControlFields snapshot={snapshot()} onStage={onStage} onInspectBridge={vi.fn()}/>);});
  await act(async()=>{view.root.findAllByType('button').find(b=>b.children.join('')==='Add bridge recipient')!.props.onClick();});
  const select=view.root.findByProps({'aria-label':'Destination network'});
  const options=select.findAllByType('option').map(o=>o.children.join(''));
  expect(options).toEqual(['Choose network','Ethereum','Optimism','HyperEVM','Robinhood']);
  expect(JSON.stringify(view.toJSON())).not.toMatch(/chain ID/i);
  await act(async()=>{select.props.onChange({target:{value:'10'}});});
  await act(async()=>{view.root.findByProps({'aria-label':'Bridge recipient address'}).props.onChange({target:{value:address('9')}});});
  await act(async()=>{await view.root.findAllByType('button').find(b=>b.children.join('')==='Add change')!.props.onClick();});
  expect(onStage).toHaveBeenCalledWith({kind:'set_bridge_recipient',destination_chain_id:'10',recipient:address('9'),allowed:true});
  const html=renderToStaticMarkup(<ControlReviewPanel scope={scope} review={review({kind:'set_bridge_recipient',destination_chain_id:'1',recipient:address('6'),allowed:false})} onObserved={vi.fn()}/>);
  expect(html).toContain('Bridge recipient · Ethereum');
  expect(html).not.toMatch(/[Cc]hain 1\b/);
 });
});

describe('the older Waiting times panel',()=>{
 it('a wait is one of Orbit’s four choices; 0 or any other value is refused before it reaches the Safe',async()=>{
  const {act,create}=await import('react-test-renderer');
  const onStage=vi.fn(async()=>true);
  let view=create(<div/>);
  // snapshot(): the instruction wait is 60 s (off-list), the swap wait 0 (never set).
  await act(async()=>{view=create(<ControlFields snapshot={snapshot()} onStage={onStage} onInspectBridge={vi.fn()}/>);});
  await act(async()=>{view.root.findByProps({'aria-label':'Edit wait between repeated instructions'}).props.onClick();});
  const pick=view.root.findByProps({'aria-label':'Wait between repeated instructions'});
  expect(pick.type).toBe('select');
  expect(pick.findAllByType('option').map(o=>[o.props.value,o.children.join('')])).toEqual([['60','1 minute'],['30','30 seconds'],['120','2 minutes'],['600','10 minutes'],['1800','30 minutes']]);
  expect(JSON.stringify(view.toJSON())).not.toContain('0 removes the wait');
  // Keeping the off-list value is refused (it would be no change); a listed choice goes through.
  await act(async()=>{await view.root.findAllByType('button').find(b=>b.children.join('')==='Add change')!.props.onClick();});
  expect(onStage).not.toHaveBeenCalled();
  await act(async()=>{pick.props.onChange({target:{value:'600'}});});
  await act(async()=>{await view.root.findAllByType('button').find(b=>b.children.join('')==='Add change')!.props.onClick();});
  expect(onStage).toHaveBeenCalledWith({kind:'set_control',field:'instruction_cooldown_seconds',value:'600'});
  for(const field of ['swap_cooldown_seconds','instruction_cooldown_seconds','bridge_cooldown_seconds'] as const){
   for(const value of ['0','60','86400'])expect(()=>validateControlEdit({kind:'set_control',field,value})).toThrow('Choose 30 seconds, 2, 10 or 30 minutes.');
   expect(()=>validateControlEdit({kind:'set_control',field,value:'030'})).toThrow(); // not a plain whole number
  }
  validateControlEdit({kind:'set_control',field:'bridge_cooldown_seconds',value:'1800'});
 });
});
