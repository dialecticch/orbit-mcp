import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {renderToStaticMarkup} from 'react-dom/server';
import {afterEach,beforeEach,describe,expect,it,vi} from 'vitest';
import {AgentStatus,NeedsBell,OwnerShell,PauseDialog,SafeSwitcher,Sidebar,shellSafes} from './OwnerShell';
import {HomeView,type HomeViewProps} from './HomePage';
import {OnchainSection} from './OnchainPause';
import type {AgentControl} from './shellContext';
import {decideReview,getAgentState,setAgentPaused,setOnchain,type NeedItem,type TimelineEntry} from '../api';
import {portfolioSummary} from './overviewModel';
import {approvedPortfolio} from './__fixtures__/portfolio';
import type {GlobalPortfolioSnapshot} from './portfolioModel';
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),getAgentState:vi.fn(),setAgentPaused:vi.fn(),decideReview:vi.fn(),setOnchain:vi.fn(),getOnchain:vi.fn(),getHome:vi.fn(),getTimeline:vi.fn(),consoleCall:vi.fn()}));

const agent=(over:Partial<AgentControl>={}):AgentControl=>({state:'running',busy:false,error:null,requestPause:vi.fn(),resume:vi.fn(),...over});
const side=(over:Partial<Parameters<typeof Sidebar>[0]>={})=>renderToStaticMarkup(<Sidebar current="home" onNavigate={()=>{}} onClose={()=>{}} {...over}/>);
const T=new Date(2026,9,26,13,47).getTime()/1000;
const line=(over:Partial<TimelineEntry>={}):TimelineEntry=>({id:'execution:x',time:T,category:'done',title:'Repay USDC',line:'Done',network:'base',technical:{status:'success',transaction:'https://basescan.org/tx/0x1'},...over});
const review:NeedItem={id:'review:pc_1',kind:'review',title:'Swap 300 USDC for NVDAc',detail:'Above your review line of $250 per action',network:'base',since:T,review:{id:'pc_1',mode:'explicit_approval',resolve_after:null,expires_unix:T+86_400},technical:{swapper_id:1}};
const proposal:NeedItem={id:'proposal:mp_1',kind:'signature',title:'Approve your agent’s new limits',since:T,proposal_id:'mp_1'};
const pfDoc={safes:[{...structuredClone(approvedPortfolio),safe:'base-safe',chain_id:8453,safe_address:'0x'+'1'.repeat(40),accounting_basis:'oracle_reference_usd'}],global:{chain_allocation:{status:'available',scope:'all_configured_safes',currency:'USD',reason:null,chains:[{chain:'base',chain_id:8453,value:'77.24'}]},warnings:[]}} as unknown as GlobalPortfolioSnapshot;
const home=(over:Partial<HomeViewProps>={}):HomeViewProps=>({
 portfolio:{value:portfolioSummary(pfDoc),failed:false,retry:vi.fn()},
 activity:{entries:[line()],failed:false,retry:vi.fn()},
 needs:{server:[review,proposal],page:[],failed:false},
 agent:agent(),protection:'on',onNeed:vi.fn(),onOpen:vi.fn(),onChanged:vi.fn(),...over});
type Node=ReactTestRenderer['root'];
const text=(node:Node):string=>node.children.map(c=>typeof c==='string'?c:text(c as Node)).join('');

let view:ReactTestRenderer|undefined;
beforeEach(()=>{vi.stubGlobal('localStorage',{getItem:vi.fn(()=>null),setItem:vi.fn()});});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.resetAllMocks();vi.unstubAllGlobals();});

const base={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const eth={safe:'eth-safe',chain:'mainnet',chainId:1,address:'0x'+'2'.repeat(40)};
const safes=shellSafes([{name:'base-safe',display_name:null},{name:'eth-safe',display_name:'Savings'}],[base,eth]);
const button=(label:string)=>view!.root.findAllByType('button').find(b=>text(b)===label||b.props['aria-label']===label)!;

describe('sidebar',()=>{
 it('lists the seven pages in order, marks the current one, and carries no agent line or plan',()=>{
  const html=side({current:'rules'});
  expect([...html.matchAll(/data-sidebar-item="([a-z]+)"/g)].map(m=>m[1])).toEqual(['home','activity','portfolio','packages','rules','billing','settings']);
  for(const label of ['Overview','Activity','Portfolio','Packages','Rules','Billing','Settings'])expect(html).toContain(`<span>${label}</span>`);
  expect(html).toMatch(/data-sidebar-item="rules" aria-current="page"/);
  expect((html.match(/aria-current="page"/g)??[]).length).toBe(1);
  expect(html).toContain('>ORBIT</button>');
  expect(html).not.toContain('data-agent-state');expect(html).not.toContain('Pause');expect(html).not.toContain('Pro until');
 });
 it('the wordmark opens Overview',()=>{
  const onNavigate=vi.fn();
  view=create(<Sidebar current="rules" onNavigate={onNavigate} onClose={()=>{}}/>);
  view.root.findByProps({className:'v-brand'}).props.onClick();
  expect(onNavigate).toHaveBeenCalledWith('home');
 });
});

describe('top bar',()=>{
 it('shows the agent state once, with Pause or Resume, and nothing it could not read',()=>{
  const running=renderToStaticMarkup(<AgentStatus agent={agent()}/>);
  expect(running).toContain('data-agent-state="running"');expect(running).toContain('Agent running');expect(running).toContain('>Pause</button>');
  expect(running).not.toContain('without protection');
  // rc.2 E2E note 4: with protection off "running" alone reads as all clear.
  expect(renderToStaticMarkup(<AgentStatus agent={agent()} protectionOff/>)).toContain('Agent running without protection');
  expect(renderToStaticMarkup(<AgentStatus agent={agent({state:'paused'})} protectionOff/>)).toContain('Agent paused');
  const paused=renderToStaticMarkup(<AgentStatus agent={agent({state:'paused'})}/>);
  expect(paused).toContain('Agent paused');expect(paused).toContain('>Resume</button>');
  for(const state of ['unknown',null] as const)expect(renderToStaticMarkup(<AgentStatus agent={agent({state})}/>)).toBe('');
 });
 it('names each Safe plainly: your own name, else its network, else its Orbit name',()=>{
  expect(safes.map(s=>s.label)).toEqual(['Base','Ethereum']);
  expect(shellSafes([{name:'base-safe',display_name:'trading'},{name:'b'}],[base,{...base,safe:'b',address:'0x'+'3'.repeat(40)}]).map(s=>s.label)).toEqual(['Base · trading','Base · b']);
 });
 it('the Safe switcher offers All Safes and each Safe, and marks the one shown',()=>{
  const closed=renderToStaticMarkup(<SafeSwitcher safes={safes} open={false} onToggle={()=>{}} onSelect={()=>{}}/>);
  expect(closed).toContain('All chains');expect(closed).toContain('aria-expanded="false"');expect(closed).not.toContain('Ethereum');
  const open=renderToStaticMarkup(<SafeSwitcher safes={safes} current={eth} open onToggle={()=>{}} onSelect={()=>{}}/>);
  expect([...open.matchAll(/data-safe-option="([a-z-]+)"/g)].map(m=>m[1])).toEqual(['all','base-safe','eth-safe']);
  expect(open).toMatch(/data-safe-option="eth-safe" aria-current="true"/);
  expect(open).toContain('aria-expanded="true"');expect(open).toContain('<span class="v-switch-text">Ethereum</span>');
 });
 it('choosing a Safe scopes the current page, and All Safes clears it',async()=>{
  vi.mocked(getAgentState).mockResolvedValue({state:'running'});
  const navigate=vi.fn();
  await act(async()=>{view=create(<OwnerShell route={{page:'packages'}} navigate={navigate} safes={safes}><p>page</p></OwnerShell>);});
  await act(async()=>button('Showing All chains').props.onClick());
  await act(async()=>view!.root.findByProps({'data-safe-option':'eth-safe'}).props.onClick());
  expect(navigate).toHaveBeenLastCalledWith({page:'packages',scope:eth});
  expect(view!.root.findAllByProps({'data-safe-option':'all'})).toHaveLength(0);
  await act(async()=>{view!.update(<OwnerShell route={{page:'activity',section:'actions',scope:eth}} navigate={navigate} safes={safes}><p>page</p></OwnerShell>);});
  await act(async()=>button('Showing Ethereum').props.onClick());
  await act(async()=>view!.root.findByProps({'data-safe-option':'all'}).props.onClick());
  expect(navigate).toHaveBeenLastCalledWith({page:'activity',section:'actions'});
  // Picking the Safe already shown changes nothing.
  await act(async()=>button('Showing Ethereum').props.onClick());
  await act(async()=>view!.root.findByProps({'data-safe-option':'eth-safe'}).props.onClick());
  expect(navigate).toHaveBeenCalledTimes(2);
 });
 it('a connected wallet Orbit can’t confirm shows no address to copy, and says why',async()=>{
  vi.mocked(getAgentState).mockResolvedValue({state:'running'});
  const at=(rows:Parameters<typeof shellSafes>[0])=><OwnerShell route={{page:'home',scope:base}} navigate={vi.fn()} safes={shellSafes(rows,[base])}><p>page</p></OwnerShell>;
  await act(async()=>{view=create(at([{name:'base-safe',ownership_not_confirmed:true}]));});
  expect(JSON.stringify(view!.toJSON())).not.toContain('Copy address');
  expect(view!.root.findByProps({'data-wallet-not-confirmed':true}).children.join('')).toContain('don’t send money to it');
  // Every other wallet keeps its address and says nothing.
  await act(async()=>{view!.update(at([{name:'base-safe'}]));});
  expect(JSON.stringify(view!.toJSON())).toContain('Copy address: Base');
  expect(view!.root.findAllByProps({'data-wallet-not-confirmed':true})).toHaveLength(0);
 });
 it('hides the switcher when no Safe is configured yet',async()=>{
  vi.mocked(getAgentState).mockResolvedValue({state:'running'});
  await act(async()=>{view=create(<OwnerShell route={{page:'home'}} navigate={vi.fn()}><p>page</p></OwnerShell>);});
  expect(view!.root.findAllByProps({'data-switcher':'safes'})).toHaveLength(0);
 });
 it('the bell counts what needs you and lists it; each entry opens its place',async()=>{
  const open=vi.fn();
  expect(renderToStaticMarkup(<NeedsBell waiting={0} open={false} onToggle={()=>{}} onOverview={()=>{}}/>)).toContain('aria-label="Needs you, nothing waiting"');
  const listed=renderToStaticMarkup(<NeedsBell needs={[{title:'Approve your agent’s new limits',onOpen:open},{title:'Confirm your approval keys',onOpen:open}]} waiting={5} open onToggle={()=>{}} onOverview={()=>{}}/>);
  expect(listed).toContain('aria-label="Needs you, 2"');expect(listed).toContain('>2</span>');
  expect(listed).toContain('Approve your agent’s new limits');expect(listed).toContain('Confirm your approval keys');
  expect(renderToStaticMarkup(<NeedsBell needs={[]} waiting={0} open onToggle={()=>{}} onOverview={()=>{}}/>)).toContain('Nothing needs you');
  vi.mocked(getAgentState).mockResolvedValue({state:'running'});
  await act(async()=>{view=create(<OwnerShell route={{page:'rules'}} navigate={vi.fn()} needs={[{title:'Approve your agent’s new limits',onOpen:open}]}><p>page</p></OwnerShell>);});
  expect(view!.root.findAllByProps({id:'v-needs-menu'})).toHaveLength(0);
  await act(async()=>button('Needs you, 1').props.onClick());
  await act(async()=>view!.root.findByProps({'data-need-option':0}).props.onClick());
  expect(open).toHaveBeenCalledTimes(1);
  // The same count is on Overview in the sidebar.
  expect(view!.root.findByProps({className:'v-count'}).children).toEqual(['1']);
 });
 it('without a list, the bell shows the waiting count and opens Overview',async()=>{
  vi.mocked(getAgentState).mockResolvedValue({state:'running'});
  const navigate=vi.fn();
  await act(async()=>{view=create(<OwnerShell route={{page:'rules',scope:base}} navigate={navigate} waiting={3}><p>page</p></OwnerShell>);});
  await act(async()=>button('Needs you, 3').props.onClick());
  await act(async()=>button('3 things are waiting for you').props.onClick());
  expect(navigate).toHaveBeenCalledWith({page:'home',scope:base});
 });
 it('shows the changes chip slot before the agent state',async()=>{
  vi.mocked(getAgentState).mockResolvedValue({state:'running'});
  await act(async()=>{view=create(<OwnerShell route={{page:'home'}} navigate={vi.fn()} changesChip={<span data-chip>2 changes</span>}><p>page</p></OwnerShell>);});
  const html=JSON.stringify(view!.toJSON());
  expect(html.indexOf('data-chip')).toBeGreaterThan(-1);expect(html.indexOf('data-chip')).toBeLessThan(html.indexOf('data-agent-state'));
 });
 it('Escape closes an open list first, then the phone menu',async()=>{
  const target=new EventTarget();vi.stubGlobal('window',target);
  const press=()=>target.dispatchEvent(Object.assign(new Event('keydown'),{key:'Escape'}));
  vi.mocked(getAgentState).mockResolvedValue({state:'running'});
  await act(async()=>{view=create(<OwnerShell route={{page:'home'}} navigate={vi.fn()} safes={safes}><p>page</p></OwnerShell>);});
  const root=()=>view!.root.findByProps({className:'owner-portfolio op-app v15 v-shell'});
  await act(async()=>button('Open the menu').props.onClick());
  await act(async()=>button('Showing All chains').props.onClick());
  expect(view!.root.findAllByProps({id:'v-safe-menu'})).toHaveLength(1);
  await act(async()=>{press();});
  expect(view!.root.findAllByProps({id:'v-safe-menu'})).toHaveLength(0);expect(root().props['data-drawer']).toBe('open');
  await act(async()=>{press();});
  expect(root().props['data-drawer']).toBe('closed');
 });
});

describe('shell behaviour',()=>{
 it('opens and closes the phone drawer, and navigates from it',async()=>{
  vi.mocked(getAgentState).mockResolvedValue({state:'running'});
  const navigate=vi.fn();
  await act(async()=>{view=create(<OwnerShell route={{page:'home'}} navigate={navigate}><p>page</p></OwnerShell>);});
  const root=()=>view!.root.findByProps({className:'owner-portfolio op-app v15 v-shell'});
  expect(root().props['data-drawer']).toBe('closed');
  await act(async()=>view!.root.findByProps({'aria-label':'Open the menu'}).props.onClick());
  expect(root().props['data-drawer']).toBe('open');
  await act(async()=>view!.root.findByProps({'data-sidebar-item':'billing'}).props.onClick());
  expect(navigate).toHaveBeenCalledWith({page:'billing'});
  expect(root().props['data-drawer']).toBe('closed');
  await act(async()=>view!.root.findByProps({'aria-label':'Open the menu'}).props.onClick());
  await act(async()=>view!.root.findByProps({'aria-label':'Close the menu'}).props.onClick());
  expect(root().props['data-drawer']).toBe('closed');
 });
 it('opens Rules, Billing and Settings on the Base Safe when none is chosen, and keeps Overview and Packages unscoped',async()=>{
  vi.mocked(getAgentState).mockResolvedValue({state:'running'});
  const navigate=vi.fn();
  await act(async()=>{view=create(<OwnerShell route={{page:'home'}} navigate={navigate} defaultScope={base}><p>page</p></OwnerShell>);});
  for(const item of ['rules','billing','settings','home','packages'])await act(async()=>view!.root.findByProps({'data-sidebar-item':item}).props.onClick());
  expect(navigate.mock.calls.map(c=>c[0].scope)).toEqual([base,base,base,undefined,undefined]);
  expect(navigate.mock.calls.map(c=>c[0].page)).toEqual(['rules','billing','settings','home','packages']);
 });
 it('pauses only after the confirmation, and keeps the dialog open with a reason when it fails',async()=>{
  vi.mocked(getAgentState).mockResolvedValue({state:'running'});
  vi.mocked(setAgentPaused).mockRejectedValueOnce(new Error('HTTP 503')).mockResolvedValueOnce({state:'paused'});
  await act(async()=>{view=create(<OwnerShell route={{page:'home'}} navigate={vi.fn()}><p>page</p></OwnerShell>);});
  await act(async()=>view!.root.findAllByType('button').find(b=>b.children.join('')==='Pause')!.props.onClick());
  expect(setAgentPaused).not.toHaveBeenCalled();
  const confirm=()=>view!.root.findAllByType('button').find(b=>b.children.join('')==='Pause agent')!;
  await act(async()=>confirm().props.onClick());
  expect(setAgentPaused).toHaveBeenCalledWith(true);
  expect(view!.root.findByProps({'data-dialog':'pause'})).toBeTruthy();
  expect(JSON.stringify(view!.toJSON())).toContain('Nothing changed. Orbit couldn’t pause your agent just now. Try again.');
  await act(async()=>confirm().props.onClick());
  expect(view!.root.findByProps({'data-agent-state':'paused'})).toBeTruthy();
  // Only the agent was asked to pause, so the window closes and nothing goes on-chain.
  expect(view!.root.findAllByProps({'data-dialog':'pause'})).toHaveLength(0);expect(setOnchain).not.toHaveBeenCalled();
 });
 const openPause=async()=>{
  vi.mocked(getAgentState).mockResolvedValue({state:'running'});vi.mocked(setAgentPaused).mockResolvedValue({state:'paused'});
  await act(async()=>{view=create(<OwnerShell route={{page:'home'}} navigate={vi.fn()}><p>page</p></OwnerShell>);});
  await act(async()=>button('Pause').props.onClick());
  await act(async()=>view!.root.findByProps({type:'checkbox'}).props.onChange({target:{checked:true}}));
 };
 it('also pauses on-chain in the same step when ticked, and says what happened per network',async()=>{
  vi.mocked(setOnchain).mockResolvedValueOnce({networks:[
   {safe:'base-safe',network:'base',state:'sent',sentence:'Base: the pause was sent by your protection key. No signature needed.'},
   {safe:'eth-safe',network:'mainnet',state:'waiting_for_you',sentence:'Ethereum: approve the pause in your Safe app. It’s waiting under Needs you.'},
  ]});
  await openPause();
  // Ticking says what an on-chain pause also stops, before anything is sent.
  expect(JSON.stringify(view!.toJSON())).toContain('your agent can’t close positions or pay back loans either');expect(setOnchain).not.toHaveBeenCalled();
  await act(async()=>button('Pause agent').props.onClick());
  expect(setAgentPaused).toHaveBeenCalledWith(true);expect(setOnchain).toHaveBeenCalledTimes(1);expect(setOnchain).toHaveBeenCalledWith('pause');
  const json=JSON.stringify(view!.toJSON());
  expect(json).toContain('Your agent is paused.');expect(json).toContain('Base: the pause was sent by your protection key.');expect(json).toContain('Ethereum: approve the pause in your Safe app.');
  await act(async()=>button('Done').props.onClick());
  expect(view!.root.findAllByProps({'data-dialog':'pause'})).toHaveLength(0);
 });
 it('an on-chain pause that fails leaves the agent paused, says so, and can be tried again',async()=>{
  vi.mocked(setOnchain).mockRejectedValueOnce(new Error('offline')).mockResolvedValueOnce({networks:[{safe:'base-safe',network:'base',state:'sent',sentence:'Base: the pause was sent by your protection key.'}]});
  await openPause();await act(async()=>button('Pause agent').props.onClick());
  expect(JSON.stringify(view!.toJSON())).toContain('Your agent is paused.');expect(JSON.stringify(view!.toJSON())).toContain('Orbit couldn’t confirm this, so it may have gone out. You can press again now.');
  await act(async()=>button('Try again').props.onClick());
  expect(setOnchain).toHaveBeenCalledTimes(2);expect(JSON.stringify(view!.toJSON())).toContain('Base: the pause was sent');
 });
 it('a pause that fails sends nothing on-chain',async()=>{
  await openPause();vi.mocked(setAgentPaused).mockReset().mockRejectedValueOnce(new Error('HTTP 503'));
  await act(async()=>button('Pause agent').props.onClick());
  expect(setOnchain).not.toHaveBeenCalled();expect(JSON.stringify(view!.toJSON())).toContain('Nothing changed.');
 });
 it('one wallet shown: its network’s mark is on the menu and its full address can be copied',async()=>{
  vi.mocked(getAgentState).mockResolvedValue({state:'running'});const writeText=vi.fn(async()=>{});vi.stubGlobal('navigator',{clipboard:{writeText}});
  await act(async()=>{view=create(<OwnerShell route={{page:'home',scope:eth}} navigate={vi.fn()} safes={safes}><p>page</p></OwnerShell>);});
  await act(async()=>button('Copy address: Ethereum').props.onClick());
  expect(writeText).toHaveBeenCalledWith(eth.address);
  expect(JSON.stringify(view!.toJSON())).toContain('Address copied');
  await act(async()=>{view!.update(<OwnerShell route={{page:'home'}} navigate={vi.fn()} safes={safes}><p>page</p></OwnerShell>);});
  expect(view!.root.findAllByType('button').some(b=>String(b.props['aria-label']).startsWith('Copy address'))).toBe(false);
 });
 it('starts with a link to the page itself',async()=>{
  vi.mocked(getAgentState).mockResolvedValue({state:'running'});
  await act(async()=>{view=create(<OwnerShell route={{page:'home'}} navigate={vi.fn()}><p>page</p></OwnerShell>);});
  const a=view!.root.findByType('a');expect(a.props.href).toBe('#page');expect(text(a)).toBe('Skip to the page');expect(view!.root.findByType('main').props.id).toBe('page');
 });
 it('a waiting Safe-app change offers the file and the app; the Agent page offers to prepare the lift',()=>{
  const item:NeedItem={id:'onchain:base-safe',kind:'signature',title:'Approve the on-chain pause on Base',since:T,batch:{file_name:'base-safe-pause.json',tx_builder_json:{},safe_app_url:'https://app.safe.global/transactions/queue?safe=base:0x1'}};
  const html=renderToStaticMarkup(<HomeView {...home({needs:{server:[item],page:[],failed:false}})}/>);
  expect(html).toContain('Download the file');expect(html).toContain('Open your Safe app');expect(html).toContain('href="https://app.safe.global/');
  const section=renderToStaticMarkup(<OnchainSection lines={[{safe:'base-safe',network:'base',state:'paused',sentence:'Base: paused on-chain. Only you can lift it.'}]} onLift={vi.fn()} lifting={false} liftResult={null}/>);
  expect(section).toContain('Base: paused on-chain. Only you can lift it.');expect(section).toContain('Prepare the lift');
  expect(renderToStaticMarkup(<OnchainSection lines={[{safe:'b',network:'base',state:'running',sentence:'Base: running.'}]} onLift={vi.fn()} lifting={false} liftResult={null}/>)).toBe('');
 });
 it('an agent read that fails is unknown, so nothing claims it is running',async()=>{
  vi.mocked(getAgentState).mockRejectedValue(new Error('offline'));
  await act(async()=>{view=create(<OwnerShell route={{page:'home'}} navigate={vi.fn()}><p>page</p></OwnerShell>);});
  expect(view!.root.findAllByProps({'data-agent-state':'running'})).toHaveLength(0);
 });
});

describe('Overview',()=>{
 it('leads with what needs you, then Needs you, the total and recent activity',()=>{
  const html=renderToStaticMarkup(<HomeView {...home()}/>);
  for(const t of ['2 things need you.','Needs you','Swap 300 USDC for NVDAc','Above your review line of $250 per action','Approve','Reject','Review and sign','Total value','$77.24','Recent activity','Repay USDC','View all','View portfolio','Protection on'])expect(html).toContain(t);
  // The breakdown lives on Portfolio now.
  for(const t of ['By type','By network','Top holdings'])expect(html).not.toContain(t);
  // No more summary cards, big Pause or actions headline: the top bar has Pause.
  for(const t of ['Pause agent','Actions today','op-cards'])expect(html).not.toContain(t);
  // The record stays behind Details until asked for.
  expect(html).not.toContain('Swapper id');expect(html).toContain('>Details<');
 });
 it('with no Safe yet, it says so and there is nothing to pause or protect',()=>{
  const html=renderToStaticMarkup(<HomeView {...home({notSetUp:true,needs:{server:[],page:[],failed:false}})}/>);
  expect(html).toContain('Let’s finish setting up your agent.');
  expect(html).not.toContain('Pause agent');expect(html).not.toContain('Your agent is running');expect(html).not.toContain('data-protection');
 });
 it('approves a review in one click and reads again; a failed decision says so plainly',async()=>{
  const p=home();
  vi.mocked(decideReview).mockResolvedValueOnce({approved:true}).mockRejectedValueOnce(new Error('HTTP 422'));
  await act(async()=>{view=create(<HomeView {...p}/>);});
  const button=(label:string)=>view!.root.findAllByType('button').find(b=>text(b)===label)!;
  await act(async()=>button('Approve').props.onClick());
  expect(decideReview).toHaveBeenCalledWith('pc_1','approve');expect(p.onChanged).toHaveBeenCalledTimes(1);
  await act(async()=>button('Reject').props.onClick());
  expect(decideReview).toHaveBeenLastCalledWith('pc_1','reject');
  expect(JSON.stringify(view!.toJSON())).toContain('That didn’t go through. Nothing changed; check Activity, then try again.');
 });
 it('drills down from each section, opens a signature and the protection action',async()=>{
  const p=home({onProtection:vi.fn()});
  await act(async()=>{view=create(<HomeView {...p}/>);});
  const buttons=view!.root.findAllByType('button');
  await act(async()=>buttons.find(b=>text(b).includes('Review and sign'))!.props.onClick());
  expect(p.onNeed).toHaveBeenCalledWith({kind:'proposal',id:'mp_1'});
  await act(async()=>buttons.find(b=>text(b)==='View all')!.props.onClick());
  await act(async()=>buttons.find(b=>text(b)==='View portfolio')!.props.onClick());
  expect(p.onOpen).toHaveBeenCalledWith('portfolio');expect(p.onOpen).toHaveBeenCalledWith('activity');
  await act(async()=>buttons.find(b=>text(b).includes('Protection'))!.props.onClick());
  expect(p.onProtection).toHaveBeenCalledTimes(1);
 });
 it('has a calm empty state, and no Needs-you card when nothing needs you',()=>{
  const html=renderToStaticMarkup(<HomeView {...home({needs:{server:[],page:[],failed:false},portfolio:{value:portfolioSummary({safes:[],global:{warnings:[]}} as unknown as GlobalPortfolioSnapshot),failed:false,retry:vi.fn()},activity:{entries:[],failed:false,retry:vi.fn()}})}/>);
  expect(html).toContain('Add money to get started.');expect(html).not.toContain('v-needs');expect(html).toContain('Nothing here yet. When you add money to your wallet, it shows here.');expect(html).toContain('Nothing has happened yet.');
 });
 it('a failed read says so per section, with Try again, and the page’s own steps still show',()=>{
  const html=renderToStaticMarkup(<HomeView {...home({portfolio:{value:null,failed:true,retry:vi.fn()},activity:{entries:null,failed:true,retry:vi.fn()},needs:{server:null,page:[{id:'setup',title:'Finish setting up your agent'}],failed:true}})}/>);
  // Everything failed: the heading says so with Try again; the page's own steps still show, with no failure line in the card.
  expect(html).toContain('Orbit isn’t answering just now.');expect(html).toContain('Nothing was changed. This page keeps trying.');expect(html).toContain('>Try again</button></p>');
  expect(html).not.toContain('We couldn’t check what needs you just now.');expect(html).toContain('Finish setting up your agent');
  // One part failed: that part says so, with Try again.
  const parts=renderToStaticMarkup(<HomeView {...home({portfolio:{value:null,failed:true,retry:vi.fn()},activity:{entries:null,failed:true,retry:vi.fn()}})}/>);
  expect(parts).toContain('Couldn’t load your balances just now.');expect(parts).toContain('Couldn’t load your activity just now.');
  // Only the Needs-you read failed: the card says so.
  const needsOnly=renderToStaticMarkup(<HomeView {...home({needs:{server:null,page:[],failed:true}})}/>);
  expect(needsOnly).toContain('We couldn’t check what needs you just now.');
  // A later read failed: the last known values stay, with their time.
  const stale=renderToStaticMarkup(<HomeView {...home({staleAt:'09:12 today',portfolio:{value:home().portfolio.value,failed:true,retry:vi.fn(),old:'09:12 today'}})}/>);
  expect(stale).toContain('What you see is from 09:12 today, and something may be waiting for you. Orbit keeps trying.');expect(stale).toContain('$77.24');
 });
 it('says when the agent is paused, and claims nothing when its state is unknown',()=>{
  expect(renderToStaticMarkup(<HomeView {...home({agent:agent({state:'paused'})})}/>)).toContain('Your agent is paused.');
  const unknown=renderToStaticMarkup(<HomeView {...home({agent:agent({state:'unknown'})})}/>);
  expect(unknown).not.toContain('Pause agent');expect(unknown).not.toContain('running');
 });
});

describe('Overview notices and the Pause dialog',()=>{
 it('Overview carries no actions-today headline (0.1.5)',()=>{
  expect(renderToStaticMarkup(<HomeView {...home()}/>)).not.toContain('Actions today');
 });
 it('notices open the page that fixes them',async()=>{
  const p=home({needs:{server:[{id:'wallets:base-safe',kind:'notice',title:'Confirm the approval keys that control your wallet on Base',since:T,open:'wallets',open_safe:'base-safe'},{id:'renewal:0',kind:'notice',title:'Your plan needs you',since:T,open:'billing'}],page:[],failed:false}});
  await act(async()=>{view=create(<HomeView {...p}/>);});
  await act(async()=>view!.root.findAllByType('button').find(b=>text(b)==='Confirm approval keys')!.props.onClick());
  expect(p.onNeed).toHaveBeenCalledWith({kind:'open',to:'wallets',safe:'base-safe'});
  await act(async()=>view!.root.findAllByType('button').find(b=>text(b)==='Open Billing')!.props.onClick());
  expect(p.onNeed).toHaveBeenLastCalledWith({kind:'open',to:'billing',safe:null});
 });
 it('asks plainly and offers a way out',()=>{
  const html=renderToStaticMarkup(<PauseDialog busy={false} error={null} onConfirm={vi.fn()} onCancel={vi.fn()}/>);
  expect(html).toContain('Pause your agent?');expect(html).toContain('Keep running');expect(html).toContain('role="alertdialog"');
  expect(html).toContain('It can still close positions.');expect(html).toContain('Your agent could undo this pause if it can run commands on its computer. To stop it for good, take away its access in the Safe app.');expect(html).not.toContain('For a hard stop');
 });
});
