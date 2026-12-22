import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {MandatePanel,type Interview} from './MandatePanel';
import {consoleCall} from '../api';
vi.mock('../api',()=>({consoleCall:vi.fn()}));
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.resetAllMocks();});
const interview:Interview={base_fingerprint:'original-signed-revision',stage:'interview',safes:['base-safe'],fields:[{field:'chains.base.max_actions_per_hour',question:'Hourly limit',accepts:'number',baseline:null,suggested_value:'4',rationale:'Existing legacy value',decided:false}],undecided:['chains.base.max_actions_per_hour'],next:'Review',note:'',scope_correction:{reason:'Legacy key',prior_entries:{'base-safe':{max_actions_per_hour:4}},prefill_ready:true,proposal:{rows:[{source_key:'base-safe',value:{max_actions_per_hour:4},proposed_destination:{chain:'base',chain_id:8453,safes:[{name:'base-safe',address:'0x'+'1'.repeat(40)}]},candidates:[],issues:[]}],issues:[]}}};
it('prefills migration values for explicit review and sends only a proposal after Apply',async()=>{
 vi.mocked(consoleCall).mockResolvedValueOnce(interview).mockResolvedValueOnce({stage:'proposed',proposal_id:'review',proposed_version:5,owner_values:{'chains.base.max_actions_per_hour':'4'}});
 const onProposed=vi.fn();await act(async()=>{view=create(<MandatePanel settingsView onProposed={onProposed}/>);});
 expect(consoleCall).toHaveBeenCalledExactlyOnceWith('propose_global_mandate',{});expect(onProposed).not.toHaveBeenCalled();
 expect(JSON.stringify(view!.toJSON())).toContain('Review chain scope update');
 const apply=view!.root.findAllByType('button').find(b=>b.children.includes('Propose changes'))!;expect(apply.props.disabled).toBe(false);
 await act(async()=>apply.props.onClick());
 expect(consoleCall).toHaveBeenLastCalledWith('propose_global_mandate',{answers:{'chains.base.max_actions_per_hour':'4'},expected_base:'original-signed-revision'});
 expect(JSON.stringify(view!.toJSON())).toContain('Pending owner review and signature');
});
it('the proposal card names each proposed value through the same field names as the sign screen',async()=>{
 vi.mocked(consoleCall).mockResolvedValueOnce(interview).mockResolvedValueOnce({stage:'proposed',proposal_id:'review',proposed_version:5,safes:['base-safe'],owner_values:{global:{caps:{per_tx:'<none>'}},chains:{base:{max_actions_per_hour:'4'}}}});
 await act(async()=>{view=create(<MandatePanel settingsView/>);});
 await act(async()=>view!.root.findAllByType('button').find(b=>b.children.includes('Propose changes'))!.props.onClick());
 const page=JSON.stringify(view!.toJSON());
 expect(page).not.toContain('Global.caps.per tx');expect(page).not.toContain('Nothing is in force yet');expect(page).toContain('No limit');
});
it('opens the canonical field review for legacy entries instead of proposing profile defaults',async()=>{
 vi.mocked(consoleCall).mockResolvedValue(interview);
 await act(async()=>{view=create(<MandatePanel/>);});
 expect(view!.root.findByProps({'data-mandate-long':true})).toBeDefined();
 expect(view!.root.findByType('input').props.value).toBe('4');expect(consoleCall).toHaveBeenCalledOnce();
});

it('V1: the grouped view reads with signed meanings and no controls, and turns editable in place',async()=>{
 vi.mocked(consoleCall).mockResolvedValue({...interview,scope_correction:undefined,fields:[{field:'global.caps.per_tx',question:'Per-action cap',accepts:'number',baseline:'2500',suggested_value:null,rationale:'',decided:true},{field:'global.caps.max_perp_leverage',question:'Perp leverage',accepts:'number or none',baseline:null,suggested_value:null,rationale:'',decided:true},...interview.fields]});
 await act(async()=>{view=create(<MandatePanel settingsView readOnly/>);});
 let text=JSON.stringify(view!.toJSON());
 for(const group of ['Limits','Per-chain overrides'])expect(text).toContain(group);
 expect(text).toContain('No cap');expect(text).toContain('2500');expect(text).not.toContain('Not set');
 expect(view!.root.findAllByType('button').map(b=>b.children.join(''))).not.toContain('Change Most per action');
 expect(text).not.toContain('Propose changes');expect(text).not.toContain('Guided choices');expect(text).not.toContain('Every field');
 await act(async()=>{view!.update(<MandatePanel settingsView onClose={vi.fn()}/>);});
 text=JSON.stringify(view!.toJSON());
 expect(view!.root.findAllByType('button').some(b=>b.props['aria-label']==='Change Most per action')).toBe(true);
 expect(text).toContain('Propose changes');expect(text).toContain('You review and sign the change; nothing changes until then.');
 expect(view!.root.findAllByType('button').find(b=>b.children.join('')==='Propose changes')!.props.disabled).toBe(true);
});

it('V1: literal interview words render as their signed meanings, per-chain rows use the sign-screen names, and formatted values drop the unit',async()=>{
 const row=(field:string,baseline:string|null,accepts='text')=>({field,question:`Question ${field}`,accepts,baseline,suggested_value:null,rationale:'',decided:true});
 vi.mocked(consoleCall).mockResolvedValue({...interview,scope_correction:undefined,fields:[
  row('global.caps.per_target','none'),row('global.caps.per_token','none'),row('global.caps.max_group_leverage','none'),row('global.caps.max_position_concentration_pct','none'),row('global.review.quiet_hours','none'),
  row('global.caps.max_perp_leverage','no cap'),row('global.review.window_s','900'),row('global.caps.per_tx','2500'),
  row('chains.base-machine.allow_debt_positions','inherit'),row('chains.base-machine.max_actions_per_hour','none'),
 ]});
 await act(async()=>{view=create(<MandatePanel settingsView readOnly/>);});
 const text=JSON.stringify(view!.toJSON());
 for(const expected of ['No limit per address set','Same as per-action cap','No limit','No cap','Inherits global','15 min'])expect(text).toContain(expected);
 expect(text).not.toContain('"none"');expect(text).not.toContain('no cap"');expect(text).not.toContain('inherit"');expect(text).not.toContain('Question chains');
 expect(text).not.toContain('15 min"},{"type":"span"');
 expect(text).toContain('2500');expect(text).toContain('accounting currency');
 expect(text).not.toContain('or none');
});

it('V1 amendment: rows carry Change with no edit step, and Cancel discards the typed values',async()=>{
 vi.mocked(consoleCall).mockResolvedValue({...interview,scope_correction:undefined,fields:[{field:'global.caps.per_tx',question:'Per-action cap',accepts:'number',baseline:'2500',suggested_value:null,rationale:'',decided:true}]});
 await act(async()=>{view=create(<MandatePanel settingsView/>);});
 const change=view!.root.findAllByType('button').find(b=>b.props['aria-label']==='Change Most per action')!;expect(change).toBeDefined();
 expect(view!.root.findAllByType('button').some(b=>b.children.join('')==='Cancel')).toBe(false);
 await act(async()=>change.props.onClick());
 await act(async()=>view!.root.findByType('input').props.onChange({target:{value:'3000'}}));
 expect(view!.root.findAllByType('button').find(b=>b.children.join('')==='Propose changes')!.props.disabled).toBe(false);
 await act(async()=>view!.root.findAllByType('button').find(b=>b.children.join('')==='Cancel')!.props.onClick());
 expect(view!.root.findAllByType('button').find(b=>b.children.join('')==='Propose changes')!.props.disabled).toBe(true);
 expect(consoleCall).toHaveBeenCalledOnce();
});
