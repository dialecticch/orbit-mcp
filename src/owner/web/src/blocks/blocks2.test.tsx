import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {renderToStaticMarkup} from 'react-dom/server';
import {afterEach,describe,expect,it} from 'vitest';
import {HoldingsTable,LineChart,NetworkIcon,Ring,Sparkline,networkKey,sortHoldings,type Holding} from './index';

let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;});
const key=(k:string)=>({key:k,preventDefault(){}});

describe('network marks',()=>{
 it('know Orbit’s networks by name or id; Hyperliquid shows the HyperEVM mark',()=>{
  expect(networkKey('base')).toBe('NET_BASE');expect(networkKey(1)).toBe('NET_ETHEREUM');expect(networkKey('mainnet')).toBe('NET_ETHEREUM');
  expect(networkKey('hyperevm')).toBe('HYPEREVM');expect(networkKey('hyperliquid')).toBe('HYPEREVM');expect(networkKey('solana')).toBeNull();
  expect(renderToStaticMarkup(<NetworkIcon chain="base"/>)).toContain('src="data:image/svg+xml,');
  expect(renderToStaticMarkup(<NetworkIcon chain="arbitrum" name="Arbitrum"/>)).toBe('<span class="b-tok sm b-net letters" aria-hidden="true">AR</span>');
 });
});

describe('ring',()=>{
 const parts=[{key:'base',label:'Base',value:300,color:'var(--g1)',mark:<NetworkIcon chain="base"/>},{key:'eth',label:'Ethereum',value:100,color:'var(--g2)'},{key:'x',label:'Empty',value:0,color:'#000'}];
 it('summarises once and names each part in the legend',()=>{
  const html=renderToStaticMarkup(<Ring title="By network" parts={parts}/>);
  expect(html).toContain('role="img" aria-label="By network: Base 75%, Ethereum 25%"');
  expect(html).not.toContain('Empty');expect((html.match(/tabindex="0"/g)??[]).length).toBe(1);
  expect(html).toContain('<span class="ttl">By network</span>');
 });
 it('moves by keyboard, pins and clears',async()=>{
  await act(async()=>{view=create(<Ring title="By type" parts={parts}/>);});
  const b=()=>view!.root.findAll(n=>n.type==='button');
  await act(async()=>b()[0].props.onKeyDown(key('End')));
  expect(b().map(x=>x.props.tabIndex)).toEqual([-1,0]);
  await act(async()=>b()[1].props.onClick());
  expect(b()[1].props['aria-pressed']).toBe(true);
  expect(JSON.stringify(view!.root.find(n=>n.props.className==='b-mid').children.map(c=>typeof c==='string'?c:c.children))).toContain('25%');
  await act(async()=>b()[1].props.onKeyDown(key('Escape')));
  expect(b()[1].props['aria-pressed']).toBe(false);
 });
});

const pts=[{label:'Mon',value:7700},{label:'Tue',value:7800},{label:'Now',value:7930}];
describe('sparkline and end label',()=>{
 it('is one picture with a start and an end',()=>{
  const html=renderToStaticMarkup(<Sparkline points={pts} label="Past week" startCaption="$7,700 a week ago"/>);
  expect(html).toContain('role="img" aria-label="Past week: $7,700 → $7,930"');expect(html).toContain('<span>$7,700 a week ago</span><span>Now</span>');
  expect(renderToStaticMarkup(<Sparkline points={pts.slice(0,1)} label="x"/>)).toBe('');
 });
 it('shows the time of a last known value instead of Now',()=>{
  expect(renderToStaticMarkup(<Sparkline points={pts} label="Past week" endLabel="09:12"/>)).toContain('<span>09:12</span>');
  const html=renderToStaticMarkup(<LineChart points={pts} endLabel="09:12"/>);
  expect(html).toContain('aria-valuetext="$7,930.00, 09:12"');expect(html).toContain('$7,930.00 at 09:12.');expect(html).toContain('<span>09:12</span>');
 });
});

const ROWS:Holding[]=[
 {id:'small',symbol:'Small balances',type:'crypto',position:'3 tokens',network:'HyperEVM',chains:['hyperevm'],value:.8,last:true},
 {id:'USDC',symbol:'USDC',token:{symbol:'USDC',chain:'base',address:'0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913'},type:'dollars',position:'In 2 places',network:'Base, Ethereum',chains:['base','ethereum'],value:900,
  places:[{key:'1',position:'In your wallet',network:'Base',chain:'base',value:500},{key:'2',protocol:'Aave',position:'Lent out',network:'Ethereum',chain:'ethereum',value:400}]},
 {id:'AERO',symbol:'AERO',type:'crypto',position:'In your wallet',network:'Base',value:null},
];
const TYPES=[{key:'dollars',label:'Dollars',color:'var(--c1)'},{key:'crypto',label:'Crypto',color:'var(--c3)'}];
describe('holdings table additions',()=>{
 it('keeps small balances last in every sort and shows a dot for them',()=>{
  for(const by of ['value','asset','network'] as const)for(const down of [true,false]){const s=sortHoldings(ROWS,by,down);expect(s[s.length-1].id).toBe('small');}
  expect(renderToStaticMarkup(<HoldingsTable rows={ROWS} types={TYPES}/>)).toContain('<span class="b-tok md letters" aria-hidden="true">·</span>');
 });
 it('shows network marks, one pile for several networks with the names read once',()=>{
  const html=renderToStaticMarkup(<HoldingsTable rows={ROWS} types={TYPES}/>);
  expect(html).toContain('<span class="b-sr">Base, Ethereum</span></span><span aria-hidden="true">Base, Ethereum</span>');
  expect((html.match(/b-net/g)??[]).length).toBe(3);
 });
 it('opens a holding from anywhere on its row, but not twice from its own button',async()=>{
  await act(async()=>{view=create(<HoldingsTable rows={ROWS} types={TYPES}/>);});
  const row=()=>view!.root.findAll(n=>n.type==='tr'&&n.props.className?.includes?.('can'))[0];
  const places=()=>view!.root.findAll(n=>n.type==='tr'&&n.props.className==='b-place').length;
  await act(async()=>row().props.onClick({target:{closest:()=>null}}));
  expect(places()).toBe(2);
  await act(async()=>row().props.onClick({target:{closest:()=>({})}}));
  expect(places()).toBe(2);
  expect(view!.root.findAll(n=>n.type==='tr'&&n.props.className?.includes?.('b-row')&&!n.props.onClick).length).toBe(2);
 });
});
