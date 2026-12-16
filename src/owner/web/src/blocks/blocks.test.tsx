import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {renderToStaticMarkup} from 'react-dom/server';
import {afterEach,describe,expect,it} from 'vitest';
import {HoldingsTable,LineChart,Sunburst,TokenIcon,arcPath,iconKey,letters,markColor,scale,share,sortHoldings,usd,type Holding,type SunGroup} from './index';
import {ICON_SVG} from './tokenIconData';

let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;});
const key=(k:string)=>({key:k,preventDefault(){}});

describe('token icons',()=>{
 it('match by contract, never by symbol',()=>{
  expect(iconKey({symbol:'USDC',chain:'base',address:'0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913'})).toBe('USDC');
  expect(iconKey({symbol:'USDC',chain:8453,address:'0x1111111111111111111111111111111111111111'})).toBeNull();
  expect(iconKey({symbol:'USDC',chain:'hyperevm',address:'0xb88339CB7199b77E23DB6E890353E22632Ba630f'})).toBe('USDC');
  expect(iconKey({symbol:'WETH',chain:'base',address:'0x4200000000000000000000000000000000000006'})).toBe('ETH');
  expect(iconKey({symbol:'PRIME',chain:'base',address:'0x6666666666666666666666666666666666666666'})).toBeNull();
  expect(iconKey({symbol:'USDC'})).toBeNull();
 });
 it('use the network coin without an address, and the HyperEVM mark for HYPE and Hyperliquid',()=>{
  expect(iconKey({symbol:'ETH',chain:'ethereum'})).toBe('ETH');
  expect(iconKey({symbol:'HYPE',chain:'hyperevm'})).toBe('HYPEREVM');
  expect(iconKey({symbol:'HYPE',chain:'hyperliquid'})).toBe('HYPEREVM');
  expect(iconKey({symbol:'BTC',chain:'hyperliquid'})).toBe('BTC');
  expect(iconKey({symbol:'PURR',chain:'hyperliquid'})).toBeNull();
 });
 it('fall back to letters, hidden from screen readers',()=>{
  expect(letters('wstETH')).toBe('ET');expect(letters('sUSDe')).toBe('US');expect(letters('NVDAc')).toBe('NV');expect(letters('kBTC')).toBe('BT');expect(letters('')).toBe('·');
  const html=renderToStaticMarkup(<TokenIcon token={{symbol:'RLUSD',chain:'ethereum',address:'0x4444444444444444444444444444444444444444'}}/>);
  expect(html).toBe('<span class="b-tok md letters" aria-hidden="true">RL</span>');
  const img=renderToStaticMarkup(<TokenIcon token={{symbol:'HYPE',chain:'hyperevm'}} size="sm"/>);
  expect(img).toContain('class="b-tok sm" aria-hidden="true"');expect(img).toContain('alt=""');expect(img).toContain('src="data:image/svg+xml,');
  expect(markColor({symbol:'X',chain:'base',address:'0x0'})).toBe('#8a8a91');
 });
 it('carry only plain shapes',()=>{
  for(const svg of Object.values(ICON_SVG)){
   expect(svg).not.toMatch(/<(script|style|image|use|foreignObject|a)\b/i);expect(svg).not.toMatch(/\son\w+=|href|javascript:/i);
  }
  expect(Object.keys(ICON_SVG)).not.toContain('PRIME');
 });
});

describe('format',()=>{
 it('writes dollars and shares the page way',()=>{
  expect(usd(1240)).toBe('$1,240');expect(usd(-3.5)).toBe('-$3.50');expect(usd(5,false)).toBe('$5');
  expect(share(0,10)).toBe('0%');expect(share(.05,10)).toBe('<1%');expect(share(5,10)).toBe('50%');expect(share(1,0)).toBe('0%');
 });
});

const GROUPS:SunGroup[]=[
 {key:'dollars',label:'Dollars',color:'var(--c1)',items:[
  {key:'a',label:'USDC',detail:'Morpho · HyperEVM',value:600,color:'#2775ca',token:{symbol:'USDC',chain:'hyperevm',address:'0xb88339CB7199b77E23DB6E890353E22632Ba630f'}},
  {key:'b',label:'USDC',detail:'In your wallet · Base',value:200,color:'#2775ca'}]},
 {key:'crypto',label:'Crypto',color:'var(--c3)',items:[{key:'c',label:'HYPE',value:200,color:'#50d2c1',token:{symbol:'HYPE',chain:'hyperevm'}},{key:'z',label:'Dust',value:0,color:'#888'}]},
 {key:'stocks',label:'Stocks',color:'var(--c4)',items:[]},
];

describe('sunburst',()=>{
 it('draws arcs that stay arcs, even for a whole ring or a sliver',()=>{
  expect(arcPath(120,104,0,Math.PI,1)).toMatch(/^M[\d. ]+ A104 104 0 0 1 [\d. ]+$/);
  expect(arcPath(120,104,0,Math.PI*2,1)).toContain(' 0 1 1 ');
  expect(arcPath(120,104,1,1.00001,1)).toMatch(/^M/);
 });
 it('summarises the picture once and names every segment in the legend',()=>{
  const html=renderToStaticMarkup(<Sunburst groups={GROUPS}/>);
  expect(html).toContain('role="img" aria-label="What you hold: Dollars 80%, Crypto 20%"');
  expect(html).not.toContain('Stocks');expect(html).not.toContain('Dust');
  expect(html).toContain('<span>Total value</span><b>$1,000</b>');
  expect((html.match(/<path /g)??[]).length).toBe(5);
  expect((html.match(/tabindex="0"/g)??[]).length).toBe(1);
 });
 it('moves with the arrow keys, pins with a press and clears with Escape',async()=>{
  await act(async()=>{view=create(<Sunburst groups={GROUPS} approx/>);});
  const buttons=()=>view!.root.findAll(n=>n.type==='button');
  expect(buttons()).toHaveLength(5);
  await act(async()=>buttons()[0].props.onKeyDown(key('ArrowDown')));
  expect(buttons().map(b=>b.props.tabIndex)).toEqual([-1,0,-1,-1,-1]);
  await act(async()=>buttons()[1].props.onKeyDown(key('End')));
  expect(buttons()[4].props.tabIndex).toBe(0);
  await act(async()=>buttons()[1].props.onClick());
  expect(buttons()[1].props['aria-pressed']).toBe(true);
  const mid=()=>view!.root.find(n=>n.props.className==='b-mid');
  expect(JSON.stringify(mid().children.map(c=>typeof c==='string'?c:c.children))).toContain('60%');
  expect(view!.root.find(n=>n.props.className?.startsWith?.('b-sun')).props.className).toBe('b-sun focusing');
  await act(async()=>buttons()[1].props.onKeyDown(key('Escape')));
  expect(buttons()[1].props['aria-pressed']).toBe(false);
  const text=(n:any):string=>typeof n==='string'?n:n.children.map(text).join('');
  expect(text(mid())).toContain('≈ ');
 });
});

describe('line chart',()=>{
 const pts=[{label:'Mon 09:00',value:9800},{label:'Tue 09:00',value:9950},{label:'Wed 09:00',value:9900},{label:'Now',value:10120}];
 it('puts every value inside round gridlines',()=>{
  const s=scale(pts.map(p=>p.value));expect(s.lo).toBeLessThanOrEqual(9800);expect(s.hi).toBeGreaterThanOrEqual(10120);expect(s.ticks[0]).toBe(s.lo);expect(s.ticks[s.ticks.length-1]).toBe(s.hi);
  expect(scale([5,5]).hi).toBeGreaterThan(scale([5,5]).lo);
 });
 it('is one slider with a spoken value and a one-sentence summary',()=>{
  const html=renderToStaticMarkup(<LineChart points={pts} note="Deposits and withdrawals count too, so this isn’t profit."/>);
  expect(html).toContain('role="slider"');expect(html).toContain('aria-valuetext="$10,120.00, now"');
  expect(html).toContain('<figcaption class="b-sr">Value over time: $9,800.00 on Mon 09:00, $10,120.00 now. Lowest $9,800.00, highest $10,120.00.</figcaption>');
  expect(renderToStaticMarkup(<LineChart points={pts.slice(0,1)}/>)).toContain('Not enough history yet.');
 });
 it('steps through readings with the keyboard',async()=>{
  await act(async()=>{view=create(<LineChart points={pts}/>);});
  const plot=()=>view!.root.find(n=>n.props.role==='slider');
  await act(async()=>plot().props.onKeyDown(key('ArrowLeft')));
  expect(plot().props['aria-valuenow']).toBe(2);expect(plot().props['aria-valuetext']).toBe('$9,900.00, Wed 09:00');
  await act(async()=>plot().props.onKeyDown(key('Home')));
  expect(plot().props['aria-valuenow']).toBe(0);
  await act(async()=>plot().props.onKeyDown(key('ArrowLeft')));
  expect(plot().props['aria-valuenow']).toBe(0);
  expect(view!.root.findAll(n=>n.props.className==='b-tip left')).toHaveLength(1);
  await act(async()=>plot().props.onKeyDown(key('End')));
  expect(plot().props['aria-valuetext']).toBe('$10,120.00, now');
 });
});

const TYPES=[{key:'dollars',label:'Dollars',color:'var(--c1)'},{key:'crypto',label:'Crypto',color:'var(--c3)'},{key:'perps',label:'Perps',color:'var(--c5)'}];
const ROWS:Holding[]=[
 {id:'USDC',symbol:'USDC',token:{symbol:'USDC',chain:'base',address:'0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913'},type:'dollars',quantity:'3,100',position:'In 3 places',network:'Base, HyperEVM',value:3100,
  places:[{key:'1',protocol:'Morpho',position:'Lent out',network:'HyperEVM',quantity:'1,240',value:1240},{key:'2',position:'In your wallet',network:'Base',quantity:'1,860',value:1860}]},
 {id:'BTC-Long',symbol:'BTC',token:{symbol:'BTC',chain:'hyperliquid'},type:'perps',side:'Long',protocol:'Hyperliquid',position:'Perp at 3×',network:'Hyperliquid',value:600,extra:'Size $1,800 · Margin $600'},
 {id:'AERO',symbol:'AERO',token:{symbol:'AERO',chain:'base',address:'0x5555555555555555555555555555555555555555'},type:'crypto',position:'In your wallet',network:'Base',value:null,note:'There’s no price for this just now, so it isn’t in the total.'},
 {id:'WETH',symbol:'WETH',token:{symbol:'WETH',chain:'base',address:'0x4200000000000000000000000000000000000006'},type:'crypto',position:'In your wallet',network:'Base',value:900,approx:true},
];

describe('holdings table',()=>{
 it('sorts priced rows first, by value, asset or network',()=>{
  expect(sortHoldings(ROWS,'value',true).map(r=>r.id)).toEqual(['USDC','WETH','BTC-Long','AERO']);
  expect(sortHoldings(ROWS,'value',false).map(r=>r.id)).toEqual(['BTC-Long','WETH','USDC','AERO']);
  expect(sortHoldings(ROWS,'asset',false).map(r=>r.id)).toEqual(['BTC-Long','USDC','WETH','AERO']);
  expect(sortHoldings(ROWS,'network',false).map(r=>r.id)).toEqual(['WETH','USDC','BTC-Long','AERO']);
 });
 it('shows a type key, plain no-price and last-known values, and the narrow line',()=>{
  const html=renderToStaticMarkup(<HoldingsTable rows={ROWS} types={TYPES}/>);
  expect(html).toContain('<ul class="b-key" aria-label="Asset types">');
  expect(html).toContain('Dollars<span>67%</span>');expect(html).not.toContain('>Stocks<');
  expect(html).toContain('No price');expect(html).toContain('<span class="drawn-glyph" data-glyph="approx">≈</span> $900');
  expect(html).toContain('aria-sort="descending"');expect(html).toContain('<caption class="b-sr">Holdings</caption>');
  expect(html).toContain('<div class="b-narrow"><small>Hyperliquid · Perp at 3×</small>');
  expect(html).toContain('There’s no price for this just now');
 });
 it('sorts from the header and opens a holding to show each place',async()=>{
  await act(async()=>{view=create(<HoldingsTable rows={ROWS} types={TYPES}/>);});
  const sortButton=(name:string)=>view!.root.findAll(n=>n.props.className==='b-sort').find(b=>b.children[0]===name)!;
  const order=()=>view!.root.findAll(n=>n.type==='tr'&&n.props.className?.startsWith?.('b-row')).map(r=>r.findAll(n=>n.type==='b')[0].children[0]);
  await act(async()=>sortButton('Asset').props.onClick());
  expect(order()).toEqual(['BTC','USDC','WETH','AERO']);
  expect(view!.root.findAll(n=>n.type==='th'&&n.props['aria-sort']==='ascending')).toHaveLength(1);
  await act(async()=>sortButton('Asset').props.onClick());
  expect(order()).toEqual(['WETH','USDC','BTC','AERO']);
  const fold=view!.root.find(n=>n.props.className==='b-fold');
  expect(fold.props['aria-expanded']).toBe(false);
  await act(async()=>fold.props.onClick());
  expect(view!.root.findAll(n=>n.type==='tr'&&n.props.className==='b-place')).toHaveLength(2);
  expect(view!.root.find(n=>n.props.className==='b-fold').props['aria-expanded']).toBe(true);
 });
});
