import {afterEach,expect,it,vi} from 'vitest';
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {PlanIncluded,PLAN_PACKAGES_BUTTON,PLAN_PACKAGES_LINE,usePlanPerks} from './PlanIncluded';
import {parseOwnerNavigation,serializeOwnerNavigation} from './ownerNavigation';

// After upgrading, "You're on Basic" shows what the plan includes (its signed perks, verbatim) and one plain line with a button
// to the packages to add, which are approved once per network in the Safe app.
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;});
const text=()=>JSON.stringify(view!.toJSON());
const perks=['All yield packages','Priority support'];
const plans=(over:unknown=perks)=>vi.fn(async()=>({available:true as const,data:{tiers:[{id:'free'},{id:'basic',perks:over},{id:'pro',perks:['Pro things']}],current:null,packages:[],source:'signed_catalog' as const}}));

function Host({read,onAdd}:{read:ReturnType<typeof plans>;onAdd:()=>void}){
 const p=usePlanPerks('base-safe','basic',read as never);
 return <PlanIncluded perks={p} onAddPackages={onAdd}/>;
}

it('shows the plan’s signed perks, the one line and the button to add the included packages',async()=>{
 const read=plans(),onAdd=vi.fn();
 await act(async()=>{view=create(<Host read={read} onAdd={onAdd}/>);});
 await act(async()=>{await Promise.resolve();});
 expect(read).toHaveBeenCalledWith({safe:'base-safe'});
 expect(view!.root.findAll(n=>n.type==='li'&&n.props['data-perk']!==undefined)).toHaveLength(2);
 expect(text()).toContain('All yield packages');expect(text()).toContain('Priority support');expect(text()).not.toContain('Pro things');
 expect(text()).toContain(PLAN_PACKAGES_LINE);
 const button=view!.root.findAllByType('button').find(b=>b.children.join('')===PLAN_PACKAGES_BUTTON)!;
 await act(async()=>button.props.onClick());
 expect(onAdd).toHaveBeenCalledTimes(1);
});

it('without valid perks (none, or an unreadable plans read) the list is left out; the line and button stay',async()=>{
 for(const read of [plans(null),plans(['x'.repeat(121)]),vi.fn(async()=>{throw new Error('down');})]){
  await act(async()=>{view=create(<Host read={read as never} onAdd={()=>{}}/>);});
  await act(async()=>{await Promise.resolve();});
  expect(view!.root.findAll(n=>n.props['data-perk']!==undefined)).toHaveLength(0);
  expect(text()).toContain(PLAN_PACKAGES_LINE);
  await act(async()=>view!.unmount());
 }
 view=undefined;
});

it('the button’s place, Packages on Browse, is a valid link',()=>{
 expect(parseOwnerNavigation(serializeOwnerNavigation({page:'packages',section:'browse'}))).toMatchObject({kind:'route',route:{page:'packages',section:'browse'}});
});

it('the confirmation shows it under the payment lines',async()=>{
 const fs=await import('node:fs');
 const src=fs.readFileSync(new URL('./ChangesPage.tsx',import.meta.url),'utf8');
 expect(src).toContain("<PlanIncluded perks={planPerks} onAddPackages={()=>{setPlanOk(null);resetFlow();navigate({page:'packages',section:'browse'});}}/>");
});
