import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {LinkRow,Row,RowGroup,ToggleRow,Topic} from './Rows';
// The rows Settings and Rules are made of: one line each, opened in place.
let view:ReactTestRenderer|undefined;
afterEach(()=>{act(()=>view?.unmount());view=undefined;});
const show=async(node:React.ReactElement)=>{await act(async()=>{view=create(node);});return view!;};
const text=()=>JSON.stringify(view!.toJSON());
it('a topic is a named section with its sentence',async()=>{
 const v=await show(<Topic id="t-keys" title="Your approval keys" note="Every change needs 2 of your 3 approval keys."><p>rows</p></Topic>);
 const s=v.root.findByType('section');expect(s.props['aria-labelledby']).toBe('t-keys');
 expect(v.root.findByType('h2').props.id).toBe('t-keys');expect(text()).toContain('Every change needs 2 of your 3 approval keys.');
});
it('a closed row says its value and mounts nothing inside; pressing it asks to open',async()=>{
 const onToggle=vi.fn(),Inside=vi.fn(()=><p>inside</p>);
 const v=await show(<Row id="ver" label="Version" value="0.1.17" open={false} onToggle={onToggle}><Inside/></Row>);
 const b=v.root.findByType('button');expect(b.props['aria-expanded']).toBe(false);expect(text()).toContain('0.1.17');expect(Inside).not.toHaveBeenCalled();
 await act(async()=>b.props.onClick());expect(onToggle).toHaveBeenCalledWith('ver');
 await act(async()=>v.update(<Row id="ver" label="Version" value="0.1.17" open onToggle={onToggle}><Inside/></Row>));
 expect(v.root.findByType('button').props['aria-expanded']).toBe(true);expect(text()).toContain('inside');
});
it('marks: something to do, fine, or nothing said',async()=>{
 const v=await show(<><Row id="a" label="A" value="Off" mark="todo" open={false} onToggle={()=>{}}/><Row id="b" label="B" value="Watching" mark="ok" open={false} onToggle={()=>{}}/><Row id="c" label="C" value="Added" open={false} onToggle={()=>{}}/></>);
 expect(v.root.findAll(n=>n.type==='i').map(n=>n.props.className)).toEqual(['v-mark','v-mark ok']);
});
it('a group opens by itself when something inside needs the person, and can be closed',async()=>{
 const v=await show(<RowGroup id="g" label="Approval keys" value="3 keys, not confirmed yet" needsYou><p>kids</p></RowGroup>);
 expect(text()).toContain('kids');
 await act(async()=>v.root.findByType('button').props.onClick());expect(text()).not.toContain('kids');
 const w=await show(<RowGroup id="g" label="Networks" value="All connected"><p>kids</p></RowGroup>);
 expect(text()).not.toContain('kids');await act(async()=>w.root.findByType('button').props.onClick());expect(text()).toContain('kids');
});
it('a group opens again when something inside starts to need the person',async()=>{
 const v=await show(<RowGroup id="g" label="Networks" value="All connected"><p>kids</p></RowGroup>);
 await act(async()=>v.update(<RowGroup id="g" label="Networks" value="Base is not reachable right now" needsYou><p>kids</p></RowGroup>));
 expect(text()).toContain('kids');
});
it('a link row goes somewhere, a toggle row switches',async()=>{
 const go=vi.fn(),set=vi.fn();
 const v=await show(<><LinkRow id="add" label="Add a network" sub="Orbit sets up a wallet for you on another network." onClick={go}/><ToggleRow id="self" label="I also trade this account myself" sub="words" checked={false} onChange={set}/></>);
 const [link,sw]=v.root.findAllByType('button');await act(async()=>link.props.onClick());expect(go).toHaveBeenCalled();
 expect(sw.props.role).toBe('switch');expect(sw.props['aria-checked']).toBe(false);expect(sw.props['aria-describedby']).toBe('self-sub');
 await act(async()=>sw.props.onClick());expect(set).toHaveBeenCalledWith(true);
});
