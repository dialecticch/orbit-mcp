import { describe, expect, it } from 'vitest';
import staleEquity18 from './fixtures/stale-equity18.json';
import { renderToStaticMarkup } from 'react-dom/server';
import { globalPortfolioModel, type GlobalPortfolioSnapshot, type PortfolioSnapshot, partialPortfolio, annularSector, decimal, money, humanQuantity, visibleHoldingGroups, portfolioModel } from './portfolioModel';
import { PortfolioView } from './PortfolioPanel';
import { approvedPortfolio } from './__fixtures__/portfolio';
import { initialOwnerSection } from './ownerNavigation';
import { initialTab } from '../landing';
const fresh=()=>structuredClone(approvedPortfolio);
describe('portfolio accounting and economic holdings',()=>{
  it('nets collateral and debt once, while retaining every table row',()=>{
    const m=portfolioModel(fresh());
    expect(m.nav).toBe(decimal('77.24'));expect(m.assets).toBe(decimal('98.24'));expect(m.debt).toBe(decimal('21'));
    expect(m.holdings).toHaveLength(5);expect(m.rows).toHaveLength(6);
    expect(m.holdings.find(h=>h.name==='Leveraged ETH')?.value).toBe(decimal('19.13'));
    expect(m.rows.find(r=>r.debt)?.value).toBe(decimal('-21'));
    expect(m.types.map(t=>[t.name,money(t.value,'USD')])).toEqual([['Spot','$58.11'],['DeFi','$19.13']]);
    expect(m.positionReason).toBeNull();expect(m.typeReason).toBeNull();
  });
  it('does not treat the reserved group ID or common protocol as economic membership',()=>{
    const d=fresh(); d.positions.forEach(p=>{delete p.holding_id;delete p.holding_label;});
    const m=portfolioModel(d);expect(m.positionReason).toContain('not linked');expect(m.typeReason).toBeNull();
    expect(m.rows.find(r=>r.debt)?.value).toBe(decimal('-21'));
  });
  it('keeps separate verified markets on the same protocol separate',()=>{
    const d=fresh();d.positions.push({...d.positions[0],position_id:'other-market',holding_id:'market-b',holding_label:'Other market',value:'5',exposure_raw:'5000000'});d.nav.amount='82.24';
    const m=portfolioModel(d);expect(m.holdings).toHaveLength(6);expect(m.holdings.find(h=>h.name==='Other market')?.value).toBe(decimal('5'));
  });
  it('keeps identically named tokens at different addresses separate',()=>{
    const d=fresh();d.idle_balances[1].token=d.idle_balances[0].token;
    expect(portfolioModel(d).holdings.filter(h=>h.name==='SPCXc')).toHaveLength(2);
  });
  it.each([null,undefined,'unverifiable','NaN','-1'])('does not use NAV residual to invent missing token value %s',value=>{
    const d=fresh();d.idle_balances[0].value=value;
    const m=portfolioModel(d);expect(m.positionReason).not.toBeNull();expect(m.typeReason).not.toBeNull();expect(m.assets).toBeNull();expect(m.rows).toHaveLength(6);
  });
  it('refuses unpriced position units and invalid raw scale even when another value exists',()=>{
    const d=fresh();d.positions[0].unit='cbETH';expect(portfolioModel(d).typeReason).not.toBeNull();
    delete d.positions[0].unit;d.nav.decimals=255;expect(portfolioModel(d).positionReason).not.toBeNull();
    d.nav.decimals=6;d.positions[1].exposure_raw='21000000';expect(portfolioModel(d).rows.find(r=>r.debt)?.value).toBeNull();
  });
  it('does not draw negative net holdings, nonpositive NAV, or unattributed value',()=>{
    const d=fresh();d.positions[0].exposure_raw='10000000';d.nav.amount='47.11';
    expect(portfolioModel(d).positionReason).toContain('negative');expect(portfolioModel(d).typeReason).toContain('negative');
    d.nav.amount='77.24';expect(portfolioModel(d).typeReason).toContain('reconcile');
    for(const nav of ['0','-1']){const m=portfolioModel({...fresh(),nav:{amount:nav,currency:'USD'},positions:[],idle_balances:[]});expect(m.positionReason).not.toBeNull();}
  });
  it('does not chart bridge credit or duplicate records as ordinary allocation',()=>{
    const d=fresh();d.bridges_in_flight=[{op_id:'bridge',dest_chain:'mainnet',state:'sent',value_raw:'1000000'}];d.nav.amount='78.24';expect(portfolioModel(d).positionReason).toContain('Transfers');
    const duplicate=fresh();duplicate.idle_balances.push({...duplicate.idle_balances[0]});duplicate.nav.amount='110.85';expect(portfolioModel(duplicate).positionReason).toContain('duplicated');
  });
  it('uses exact decimals above Number precision and never assumes USDC is USD',()=>{
    expect(decimal('9007199254740993.01')! - decimal('9007199254740993')!).toBe(decimal('0.01'));
    expect(money(decimal('9007199254740993.01'),'USD')).toBe('$9,007,199,254,740,993.01');
    expect(money(decimal('1'),'USDC')).toBe('1.00 USDC');
    expect(decimal('1e3')).toBeNull();expect(decimal('0.0000000000000000001')).toBeNull();
  });
});
it('renders whole annular sectors for one holding without a stroke-dash seam',()=>{
  const path=annularSector(-Math.PI/2,1);expect((path.match(/ A /g)||[])).toHaveLength(4);expect(path).not.toMatch(/NaN|Infinity/);expect(path.endsWith(' Z')).toBe(true);
  expect(annularSector(0,0)).toBe('');expect(annularSector(0,-1)).toBe('');
});
it('renders the approved six-row snapshot and accessible unavailable charts',()=>{
  const html=renderToStaticMarkup(<PortfolioView snapshot={fresh()}/>);
  expect(html).toContain('−$21.00');expect(html).toContain('19.13');expect(html).toContain('0.01068 cbETH');expect(html).toContain('op-amount-mobile');expect(html).not.toContain('stroke-dash');
  const d=fresh();delete d.positions[1].holding_id;
  const blocked=renderToStaticMarkup(<PortfolioView snapshot={d}/>);expect(blocked).toContain('Some debts are not linked');expect(blocked).toContain('−$21.00');
});
it('preserves explicit legacy navigation while defaulting the owner area to Home (0.1.4 portal)',()=>{
  expect(initialOwnerSection(null)).toBe('home');expect(initialOwnerSection('portfolio')).toBe('portfolio');expect(initialOwnerSection('console')).toBe('settings');expect(initialOwnerSection('manage')).toBe('settings');
  expect(initialTab('setup','settled')).toBe('wizard');expect(initialTab('approvals','settled')).toBe('ceremonies');expect(initialTab('manage','incomplete')).toBe('console');
});
it('shows USD once and keeps oracle provenance outside currency amounts',()=>{
 const doc=fresh();doc.nav.currency='USD (oracle reference)';
 const model=portfolioModel(doc);expect(model.currency).toBe('USD');
 const html=renderToStaticMarkup(<PortfolioView snapshot={doc}/>);
 expect(html).toContain('$77.24');expect(html).not.toContain('USD (oracle reference)');expect(html).toContain('oracle reference prices');
});

it('retains last-good and never-priced data while hiding unavailable-price holdings',()=>{
 const d=fresh(),balance=d.idle_balances[0];
 balance.value=undefined;
 balance.indicative_value={amount:'10',age_seconds:120,source:'last_good_module_oracle_display_only',price:{observed_unix:100,identity:{chain:d.chain,token:balance.address!}}};
 d.idle_balances.push({token:'UNKNOWN',address:'0x'+'9'.repeat(40),amount:'5',quantity_unit:'UNKNOWN'});
 const model=portfolioModel(d),partial=partialPortfolio(model.rows,model.currency);
 expect(model.nav).toBe(decimal(d.nav.amount));
 expect(model.rows.find(r=>r.name===balance.token)?.detail).toContain('Last known 2m ago');
 expect(model.rows.find(r=>r.name==='UNKNOWN')?.value).toBeNull();
 expect(model.rows.find(r=>r.name==='UNKNOWN')?.quantity).toBe('5 UNKNOWN');
 expect(partial.priced).toBe(partial.total-1);expect(partial.lastKnown).toBe(1);expect(partial.currentPriced).toBe(partial.priced-1);expect(partial.net).not.toBeNull();
 const html=renderToStaticMarkup(<PortfolioView snapshot={d}/>);expect(html).toContain('Estimated subtotal');expect(html).toContain('Includes last-known estimates');
 expect(html).not.toContain('5 UNKNOWN');expect(html).toContain('Holdings under $0.50 and unpriced holdings are hidden.');
 expect(html).toContain('Current price unavailable · Last known 2m ago');
 balance.indicative_value.price.identity.chain='another-chain';
 expect(portfolioModel(d).rows.find(r=>r.name===balance.token)?.value).toBeNull();
});
it('filters holdings after accounting and preserves material debt in a small net group',()=>{
 const d=fresh();
 d.idle_balances.push(
  {token:'DUST',amount:'0.123456789123456789',quantity_unit:'DUST',value:'0.4999'},
  {token:'BOUNDARY',amount:'0.123456789123456789',quantity_unit:'BOUNDARY',value:'0.50'},
  {token:'EMPTY',amount:'0',quantity_unit:'EMPTY',value:'0'},
  {token:'NO_PRICE',amount:'42',quantity_unit:'NO_PRICE'},
 );
 const before=JSON.stringify(d),model=portfolioModel(d);
 const html=renderToStaticMarkup(<PortfolioView snapshot={d}/>);
 expect(html).not.toContain('0.123456789123456789');expect(html).toContain('0.123457 BOUNDARY');
 expect(html).not.toContain('42 NO_PRICE');expect(html).not.toContain('>DUST<');expect(html).not.toContain('>EMPTY<');
 expect(model.rows.some(r=>r.name==='NO_PRICE')).toBe(true);expect(JSON.stringify(d)).toBe(before);
 expect(html).toContain('Holdings under $0.50 and unpriced holdings are hidden.');
 const base=model.rows.find(r=>r.debt)!;
 const groups=visibleHoldingGroups([
  {...base,id:'supply',name:'Supply',value:decimal('100'),debt:false,holdingId:'loan'},
  {...base,id:'debt',name:'Debt',value:decimal('-99.9'),holdingId:'loan'},
  {...base,id:'small-supply',name:'Small supply',value:decimal('100'),debt:false,holdingId:'small'},
  {...base,id:'small-debt',name:'Small debt',value:decimal('-0.30'),holdingId:'small'},
  {...base,id:'dust-supply',name:'Dust supply',value:decimal('0.20'),debt:false,holdingId:'dust'},
  {...base,id:'dust-debt',name:'Dust debt',value:decimal('-0.10'),holdingId:'dust'},
 ],'USD');
 expect(groups.map(g=>g.id)).toEqual(['small','loan']);
 expect(groups[1].rows).toHaveLength(2);expect(groups[1].value).toBe(decimal('0.1'));
 expect(groups[0].rows.map(r=>r.name)).toEqual(['Small supply','Small debt']);
});
it('never hides pending transfers, priced or not',()=>{
 const d=fresh();
 d.bridges_in_flight=[{op_id:'op-cache-0123456789abcdef',dest_chain:'ethereum',dest_chain_id:1,state:'sent',value_raw:null,sent_unix:1_757_000_000},{op_id:'op-live',dest_chain:'ethereum',dest_chain_id:1,state:'sent',value_raw:'300000'}];
 const html=renderToStaticMarkup(<PortfolioView snapshot={d}/>);
 expect(html.match(/Bridge to Ethereum/g)).toHaveLength(2);expect(html).toContain('In transit · Excluded from subtotal · sent · Sent ');expect(html).toContain('Ref op-cache…cdef');expect(html).toContain('Ref op-live');
 expect(html).not.toContain('Holdings under $0.50 and unpriced holdings are hidden.');
});
it('formats quantities without floating point or rounding tiny holdings to zero',()=>{
 expect(humanQuantity('123456789012345678.123456789123456789')).toBe('123,456,789,012,345,678.123457');
 expect(humanQuantity('-0.123456789')).toBe('−0.123457');
 expect(humanQuantity('0.000000000000000001')).toBe('<0.000001');
 expect(humanQuantity('bad')).toBeNull();
});
it('partial charts retain healthy linked net holdings and exclude incomplete debt groups',()=>{
 const row=(id:string,value:bigint|null,chain:string,holdingId:string|null,category:'spot'|'defi',debt=false)=>({id,name:id,detail:'',quantity:null,value,chain,holdingId,holdingLabel:null,category,debt,currency:'USD'});
 const result=partialPortfolio([
  row('supply',10n,'base','loan','defi'),row('debt',-3n,'base','loan','defi',true),
  row('other-supply',5n,'base','unknown-loan','defi'),row('unknown-debt',null,'base','unknown-loan','defi',true),
  row('cash',2n,'mainnet',null,'spot')
 ],'USD');
 expect(result.net).toBe(14n);expect(result.allocationTotal).toBe(9n);
 expect(result.types.map(t=>[t.id,t.value])).toEqual([['defi',7n],['spot',2n]]);
 expect(result.chains.map(t=>[t.id,t.value])).toEqual([['base',7n],['mainnet',2n]]);
});


describe('partial transfer accounting',()=>{
 const fixture=():GlobalPortfolioSnapshot=>{
  const safe=(name:string,chain_id:number):PortfolioSnapshot=>({machine:name,chain:String(chain_id),chain_id,safe_address:'0x'+String(chain_id===1?1:2).repeat(40),accounting_basis:'oracle_reference_usd',as_of:'now',block:1,data_age_seconds:0,nav:{amount:'1',currency:'USD',decimals:8},positions:[],idle_balances:[],warnings:[]});
  const source=safe('source',1),destination=safe('destination',8453);
  source.bridges_in_flight=[{op_id:'bridge-one',dest_chain:'base',dest_chain_id:8453,state:'sent',value_raw:'100000000'}];
  destination.idle_balances=[{token:'USDC',amount:'1',quantity_unit:'USDC',value:'1'}];
  return {safes:[source,destination],global:{nav:{amount:'2',conservative:'1',in_flight_double_count_risk:{amount:'1',ops:[{op_id:'bridge-one',from_safe:'source',to_safe:'destination'}]}}}};
 };
 it('retains pending rows while excluding their risk from rendered subtotal and every chart',()=>{
  const doc=fixture(),model=globalPortfolioModel(doc),partial=partialPortfolio(model.rows,model.currency);
  expect(partial.net).toBe(decimal('1'));
  expect(partial.holdings.map(h=>h.name)).toEqual(['USDC']);
  expect(partial.types.map(h=>h.id)).toEqual(['spot']);
  expect(partial.chainTotal).toBe(decimal('1'));
  expect(model.rows.find(r=>r.category==='transit')?.value).toBe(decimal('1'));
  const html=renderToStaticMarkup(<PortfolioView snapshot={doc.safes[0] as PortfolioSnapshot} aggregate={model}/>);
  expect(html).toContain('Indicative subtotal');expect(html).toContain('Excluded from subtotal');expect(html).toContain('Bridge to Base');expect(html).not.toContain('$2.00');
 });
 it.each(['failed destination','unknown destination','unknown credit','missing risk evidence'] as const)('keeps healthy balances without inventing transfer value: %s',problem=>{
  const doc=fixture(),source=doc.safes[0] as PortfolioSnapshot;
  source.idle_balances=[{token:'ETH',amount:'1',quantity_unit:'ETH',value:'3'}];
  if(problem==='failed destination')doc.safes[1]={safe:'destination',error:'RPC unavailable'};
  if(problem==='unknown destination')delete source.bridges_in_flight![0].dest_chain_id;
  if(problem==='unknown credit')delete source.bridges_in_flight![0].value_raw;
  if(problem==='missing risk evidence')delete doc.global.nav!.in_flight_double_count_risk;
  const m=globalPortfolioModel(doc),p=partialPortfolio(m.rows,m.currency);
  expect(p.net).toBe(decimal(problem==='failed destination'?'3':'4'));
  expect(p.holdings.every(h=>h.category!=='transit')).toBe(true);
  expect(m.rows.some(r=>r.category==='transit')).toBe(true);
 });
 it('preserves a separately priced transfer to a verified external destination without subtracting a global scalar',()=>{
  const doc=fixture(),source=doc.safes[0] as PortfolioSnapshot;
  source.bridges_in_flight!.push({op_id:'external',dest_chain:'arbitrum',dest_chain_id:42161,state:'sent',value_raw:'200000000'});
  // An identically named operation in another source scope cannot exclude this credit.
  doc.global.nav!.in_flight_double_count_risk!.ops.push({op_id:'external',from_safe:'another-source',to_safe:'destination'});
  const m=globalPortfolioModel(doc),p=partialPortfolio(m.rows,m.currency);
  expect(p.net).toBe(decimal('3'));expect(p.holdings.filter(h=>h.category==='transit').map(h=>h.value)).toEqual([decimal('2')]);
 });
 it('refuses conflicting source aliases even when the destination appears external',()=>{
  const doc=fixture(),source=doc.safes[0] as PortfolioSnapshot;
  source.safe='other-alias';source.bridges_in_flight![0].dest_chain_id=42161;
  const m=globalPortfolioModel(doc);
  expect(partialPortfolio(m.rows,m.currency).net).toBe(decimal('1'));
 });
 it('excludes virtual credit from a single-Safe subtotal with no destination scope evidence',()=>{
  const doc=fixture(),m=portfolioModel(doc.safes[0] as PortfolioSnapshot);
  expect(partialPortfolio(m.rows,m.currency).net).toBeNull();expect(m.rows).toHaveLength(1);
 });
});


it('labels actual18 stale equity as last-known and never counts it as currently priced',()=>{
 const raw=structuredClone(staleEquity18.response) as unknown as GlobalPortfolioSnapshot;
 const aggregate=globalPortfolioModel(raw),snapshot=raw.safes[0] as PortfolioSnapshot;
 const partial=partialPortfolio(aggregate.rows,aggregate.currency);
 expect(snapshot.idle_balances[0].value).toBeUndefined();
 expect(snapshot.nav.amount).toBe('unverifiable');
 expect(aggregate.nav).toBeNull();
 expect(partial.currentPriced).toBe(0);expect(partial.lastKnown).toBe(1);
 expect(partial.net).toBe(decimal('3.4524'));
 expect(aggregate.rows[0].quantity).toBe('0.01 GOOGLc');
 expect(aggregate.rows[0].pricingIssue?.code).toBe('stale_oracle');
 const html=renderToStaticMarkup(<PortfolioView snapshot={snapshot} aggregate={aggregate}/>);
 expect(html).toContain('Last-known subtotal: $3.45');
 expect(html).toContain('Current valuation unavailable');
 expect(html).toContain('0 of 1 prices current');
 expect(html).toContain('Stale price · Last known 5m ago');
 expect(html.match(/Last-known estimates/g)).toHaveLength(3);
 expect(html).toContain('>1</b><span>holding</span>');
 expect(html).toContain('Estimated assets');
 expect(html).toContain('Current portfolio valuation is unavailable.');
 expect(html).toContain('this Safe authorizes NO instructions');
 expect(html).not.toContain('1 of 1 positions priced');
 expect(html).not.toContain('verified 5m ago');
 expect(html).not.toContain('Priced holdings');
 expect(html).not.toContain('not addable');
});

it('retains stale equity data and hides its row only when no last-good value is available',()=>{
 const raw=structuredClone(staleEquity18.response) as unknown as GlobalPortfolioSnapshot;
 const snapshot=raw.safes[0] as PortfolioSnapshot;
 delete snapshot.idle_balances[0].indicative_value;
 const aggregate=globalPortfolioModel(raw),partial=partialPortfolio(aggregate.rows,aggregate.currency);
 expect(partial.net).toBeNull();expect(partial.currentPriced).toBe(0);expect(partial.lastKnown).toBe(0);
 const html=renderToStaticMarkup(<PortfolioView snapshot={snapshot} aggregate={aggregate}/>);
 expect(aggregate.rows[0].quantity).toBe('0.01 GOOGLc');
 expect(html).not.toContain('0.01 GOOGLc');expect(html).not.toContain('Stale price');
 expect(html).not.toContain('$3.45');expect(html).not.toContain('Last-known estimates');
 expect(html).toContain('Unavailable');
});

it.each([0,1])('retains price provenance for stale linked position %s beside its current counterpart',index=>{
 const snapshot=fresh(),stale=snapshot.positions[index];
 snapshot.nav.amount='unverifiable';
 stale.exposure_raw=null;stale.valuation_source='unpriced';
 stale.pricing_issue={code:'stale_oracle',reason:'The oracle feed is stale.'};
 stale.indicative_value={amount:index===0?'40.13':'21',age_seconds:300,source:'last_good_module_oracle_display_only',price:{observed_unix:100,identity:{chain:snapshot.chain,token:'0x'+'1'.repeat(40)}}};
 const model=portfolioModel(snapshot),partial=partialPortfolio(model.rows,model.currency);
 expect(model.rows.find(row=>row.name===stale.label)?.detail).toContain('Stale price · Last known 5m ago');
 expect(partial.currentPriced).toBe(5);expect(partial.lastKnown).toBe(1);
 const html=renderToStaticMarkup(<PortfolioView snapshot={snapshot}/>);
 expect(html).toContain('Stale price · Last known 5m ago');
 expect(html).toContain('Estimated net');expect(html).toContain('19.13');
 expect(html).toContain('5 of 6 prices current');
 expect(html.match(/Includes last-known estimates/g)).toHaveLength(5);
 expect(html).toContain('class="op-detail">Includes last-known estimates</div>');
 delete stale.indicative_value;
 const missing=portfolioModel(snapshot).rows.find(row=>row.name===stale.label)!;
 expect(missing.value).toBeNull();expect(missing.detail).toContain('Stale price');
 expect(missing.detail).not.toContain('Last known');
});

describe('request-then-collect exits',()=>{
  // positions[0]/[1] share holding_id 'verified-market-a': the linked-group pass overwrites a grouped row's detail with
  // 'Collateral' / 'Debt', so it can never show status_for_the_user. Push a third, ungrouped position instead.
  it('puts the server\'s sentence in the position row, and nothing when there is none',()=>{
    const d=fresh();
    d.positions.push({...d.positions[0],position_id:'standalone',holding_id:null,holding_label:null,collect:{state:'pending',status_for_the_user:'Your Apple withdrawal is being processed. This can take a few days.'}});
    expect(portfolioModel(d).rows.find(r=>r.id.startsWith('position:standalone:'))?.detail)
      .toBe('Your Apple withdrawal is being processed. This can take a few days.');
    expect(renderToStaticMarkup(<PortfolioView snapshot={d}/>)).toContain('Your Apple withdrawal is being processed. This can take a few days.');
    const n=fresh();
    n.positions.push({...n.positions[0],position_id:'standalone',holding_id:null,holding_label:null,collect:{state:'none'}});
    expect(renderToStaticMarkup(<PortfolioView snapshot={n}/>)).not.toContain('withdrawal');
  });
  it('never renders the next field, the state code or the position id — only the owner\'s sentence',()=>{
    const d=fresh();
    d.positions.push({...d.positions[0],position_id:'standalone',holding_id:null,holding_label:null,collect:{state:'ready',status_for_the_user:'Your Apple withdrawal is ready to collect.',next:'collect_exit_position(standalone)'}});
    const row=portfolioModel(d).rows.find(r=>r.id.startsWith('position:standalone:'));
    expect(row?.detail).toBe('Your Apple withdrawal is ready to collect.');
    const html=renderToStaticMarkup(<PortfolioView snapshot={d}/>);
    expect(html).toContain('Your Apple withdrawal is ready to collect.');
    expect(html).not.toContain('collect_exit_position');
    expect(html).not.toContain('next');
  });
});

describe('U-RC4-2: the all-Safes page shows no technical note and no raw read error',()=>{
 it('keeps technical notes and provider text off the owner page',()=>{
  const one=(warnings:string[]):PortfolioSnapshot=>({machine:'demo',chain:'base',chain_id:8453,safe_address:'0x'+'2'.repeat(40),accounting_basis:'oracle_reference_usd',as_of:'2026-10-06T14:25:00Z',block:1,data_age_seconds:0,nav:{amount:'1',currency:'USD',decimals:8},positions:[],idle_balances:[],warnings});
  const doc:GlobalPortfolioSnapshot={safes:[one(['technical: local rootfile 0xabc != on-chain 0xdef','Showing your last saved balances from 6 Oct 2026, 14:25 UTC. We couldn\'t reach the network just now. Refresh to try again.']),{safe:'other',error:'refresh failed and no snapshot exists yet for `other`: rpc: error sending request for url (http://127.0.0.1:28545/)'}],global:{}};
  const html=renderToStaticMarkup(<PortfolioView snapshot={doc.safes[0] as PortfolioSnapshot} aggregate={globalPortfolioModel(doc)}/>);
  expect(html).toContain('Base: Showing your last saved balances from 6 Oct 2026, 14:25 UTC.');
  expect(html).toContain('other: This wallet couldn’t be read just now. Refresh to try again.');
  for(const raw of ['technical:','http','127.0.0.1','rpc:','refresh failed','data_age_seconds'])expect(html).not.toContain(raw);
 });
});
