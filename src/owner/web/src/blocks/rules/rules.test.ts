import {describe,expect,it} from 'vitest';
import {addressShape,checkLimits,checkReceivingAddress,convert,decide,differences,parseLimit,roomLeft,searchMarkets,toggleMarket,worth,type Balance,type Caps,type KnownWallet,type Limit} from './index';

const USDC_BASE='0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913';
const OWN='0x'+'12ab'.repeat(10),SAVE='0x'+'34ab'.repeat(10);
const KNOWN:KnownWallet[]=[{address:OWN,kind:'own',network:'hyperevm'},{address:SAVE,kind:'listed',network:'hyperevm',id:'savings'}];

describe('receiving address',()=>{
 it('finds missing and wrong characters',()=>{
  expect(addressShape('').code).toBe('empty');
  expect(addressShape('  0x12ab ')).toMatchObject({code:'partial',verdict:'typing',length:4});
  expect(addressShape('12ab').code).toBe('no_0x');
  expect(addressShape('0x12zz').code).toBe('bad_characters');
  expect(addressShape(OWN+'0')).toMatchObject({code:'too_long',length:41});
  expect(addressShape('0x'+'0'.repeat(40))).toMatchObject({code:'zero_address',verdict:'refused'});
 });
 it('catches a typo through the checksum, and accepts all-lowercase or all-uppercase',()=>{
  expect(addressShape(USDC_BASE)).toMatchObject({code:'ok',address:USDC_BASE.toLowerCase(),display:USDC_BASE});
  expect(addressShape(USDC_BASE.replace('fCD6','fcD6')).code).toBe('checksum_typo');
  expect(addressShape(USDC_BASE.toLowerCase()).code).toBe('ok');
  expect(addressShape('0x'+USDC_BASE.slice(2).toUpperCase()).code).toBe('ok');
 });
 it('refuses the person’s own wallet and one already on this network’s list',()=>{
  expect(checkReceivingAddress(OWN.toUpperCase().replace('0X','0x'),'base',KNOWN)).toMatchObject({code:'own_wallet',verdict:'refused'});
  expect(checkReceivingAddress(SAVE,'hyperevm',KNOWN)).toMatchObject({code:'already_listed',match:{id:'savings'}});
  expect(checkReceivingAddress(SAVE,'base',KNOWN)).toMatchObject({code:'ok',verdict:'ok',alsoListedOn:['hyperevm']});
 });
 it('flags a look-alike of a listed or own wallet and marks where it differs',()=>{
  const like='0x34ab'+'0'.repeat(32)+'34ab';
  const r=checkReceivingAddress(like,'base',KNOWN);
  expect(r).toMatchObject({code:'look_alike',verdict:'confirm',match:{id:'savings'}});
  expect(r.differs).toEqual(differences(like,SAVE));expect(r.differs![0]).toBe(6);
  expect(checkReceivingAddress('0x12ab'+'f'.repeat(32)+'12ab','base',KNOWN)).toMatchObject({code:'look_alike',match:{kind:'own'}});
  expect(checkReceivingAddress('0x34ac'+'0'.repeat(32)+'34ab','base',KNOWN).code).toBe('ok');
 });
});

const usd=(d:number)=>d*100;
const share=(p:number):Limit=>({kind:'share',bps:p*100}),fixed=(d:number):Limit=>({kind:'fixed',cents:usd(d)});
const CAPS:Caps={startingCents:{per_tx:usd(100),daily:usd(250)},ceilingCents:{per_tx:usd(1000),daily:usd(2500)}};
const read=(base:number,now=base):Balance=>({state:'read',baseCents:usd(base),nowCents:usd(now)});

describe('limits: typing and converting',()=>{
 it('reads % and $ with up to two decimals; a share above 100% is refused',()=>{
  expect(parseLimit('10','%')).toEqual({ok:true,limit:share(10)});
  expect(parseLimit('$1,250.50','$')).toEqual({ok:true,limit:{kind:'fixed',cents:125050}});
  expect(parseLimit('12.5 %','%')).toEqual({ok:true,limit:{kind:'share',bps:1250}});
  expect(parseLimit('','$')).toEqual({ok:false,code:'empty'});
  expect(parseLimit('abc','$')).toEqual({ok:false,code:'not_a_number'});
  expect(parseLimit('1.000','$')).toEqual({ok:true,limit:{kind:'fixed',cents:100}});
  expect(parseLimit('1.0010','$')).toEqual({ok:false,code:'too_many_decimals'});
  expect(parseLimit('0','%')).toEqual({ok:false,code:'zero'});
  expect(parseLimit('1.234','$')).toEqual({ok:false,code:'too_many_decimals'});
  expect(parseLimit('101','%')).toEqual({ok:false,code:'share_over_100'});
  expect(parseLimit('100','%').ok).toBe(true);
 });
 it('converts by rounding down, so a flip never allows more',()=>{
  expect(convert(share(10),read(7930))).toEqual(fixed(793));
  expect(convert(share(10),read(7935.5))).toEqual(fixed(793)); // $793.55 → $793
  expect(convert(fixed(500),read(7930))).toEqual(share(6));    // 6.3% → 6%
  expect(convert(fixed(5),read(7930))).toEqual({kind:'share',bps:6}); // under 1% keeps basis points
  expect(convert(fixed(50000),read(7930))).toEqual(share(100));
  expect(convert(share(10),{state:'unread',lastBaseCents:null})).toBeNull();
  expect(convert(share(10),{state:'no_money',startCents:usd(10000)})).toEqual(fixed(1000));
 });
});

describe('limits: what a share is worth (Orbit gives the base)',()=>{
 it('today, and new money that counts from tomorrow',()=>{
  expect(worth(share(10),'per_tx',read(1000),CAPS)).toEqual({cents:usd(100),basis:'today'});
  expect(worth(share(10),'per_tx',read(1000,5000),CAPS)).toEqual({cents:usd(100),basis:'today',tomorrowCents:usd(500),capped:undefined});
 });
 it('no money yet: measured against the planned start',()=>{
  expect(worth(share(10),'per_tx',{state:'no_money',startCents:usd(10000)},CAPS)).toEqual({cents:usd(1000),basis:'planned_start'});
 });
 it('nothing known: no amount, no findings built on it',()=>{
  const none:Caps={startingCents:{},ceilingCents:{}};
  const unread={state:'unread' as const,lastBaseCents:null};
  expect(worth(share(10),'per_tx',unread,none)).toEqual({cents:0,basis:'unknown'});
  expect(checkLimits({per_tx:share(10),daily:fixed(5)},unread,none).filter(f=>f.code==='per_tx_over_daily')).toEqual([]);
 });
 it('unreadable balance: min(share × last base, starting amount)',()=>{
  expect(worth(share(10),'per_tx',{state:'unread',lastBaseCents:usd(200)},CAPS)).toEqual({cents:usd(20),basis:'last_known'});
  expect(worth(share(10),'per_tx',{state:'unread',lastBaseCents:usd(5000)},CAPS)).toEqual({cents:usd(100),basis:'starting_amount'});
  expect(worth(share(10),'per_tx',{state:'unread',lastBaseCents:null},CAPS)).toEqual({cents:usd(100),basis:'starting_amount'});
 });
 it('the ceiling caps a share without an error',()=>{
  expect(worth(share(10),'per_tx',read(1_000_000),CAPS)).toEqual({cents:usd(1000),capped:true,basis:'today'});
  expect(checkLimits({per_tx:share(10)},read(1_000_000),CAPS)).toEqual([{key:'per_tx',code:'capped_by_ceiling',level:'hint',cents:usd(1000)}]);
 });
 it('fixed amounts stay what they say',()=>{
  expect(worth(fixed(250),'ask_tx',read(2000),CAPS)).toEqual({cents:usd(250),basis:'fixed'});
 });
});

describe('limits: refused or only a hint',()=>{
 it('ask-first must sit below its limit in the same unit; the refusal lands on the field just edited',()=>{
  expect(checkLimits({ask_tx:share(10),per_tx:share(10)},read(5000),CAPS,{edited:'ask_tx'})).toContainEqual({key:'ask_tx',code:'ask_not_below_limit',level:'refused',other:'per_tx'});
  expect(checkLimits({ask_tx:fixed(300),per_tx:fixed(200)},read(5000),CAPS,{edited:'per_tx'})).toContainEqual({key:'per_tx',code:'ask_not_below_limit',level:'refused',other:'ask_tx'});
  expect(checkLimits({ask_tx:share(10),per_tx:share(10)},read(5000),CAPS,{askFirst:false}).filter(f=>f.level==='refused')).toEqual([]);
 });
 it('a share under a fixed ask-first amount is only a hint',()=>{
  const at2000=checkLimits({ask_tx:fixed(250),per_tx:share(10)},read(2000),CAPS);
  expect(at2000).toContainEqual({key:'ask_tx',code:'ask_never_reached',level:'hint',other:'per_tx',cents:usd(200)});
  expect(at2000.some(f=>f.level==='refused')).toBe(false);
  expect(checkLimits({ask_tx:fixed(250),per_tx:share(10)},read(5000),CAPS).some(f=>f.code==='ask_never_reached')).toBe(false);
 });
 it('a fixed amount above the ceiling is refused; above the balance only a hint',()=>{
  expect(checkLimits({daily:fixed(3000)},read(2000),CAPS)).toEqual([{key:'daily',code:'over_ceiling',level:'refused',cents:usd(2500)}]);
  expect(checkLimits({daily:fixed(2400)},read(2000),CAPS)).toEqual([{key:'daily',code:'more_than_balance',level:'hint',cents:usd(2000)}]);
 });
 it('one action above a whole day is a hint on the field just edited',()=>{
  expect(checkLimits({per_tx:share(50),daily:share(25)},read(2000),CAPS)).toContainEqual({key:'per_tx',code:'per_tx_over_daily',level:'hint',other:'daily'});
  expect(checkLimits({per_tx:fixed(900),daily:share(25)},read(2000),CAPS,{edited:'daily'})).toContainEqual({key:'daily',code:'per_tx_over_daily',level:'hint',other:'per_tx'});
 });
 it('says where a share’s amount comes from in each balance state',()=>{
  const codes=(b:Balance)=>checkLimits({per_tx:share(10)},b,CAPS).map(f=>f.code);
  expect(codes(read(1000,3000))).toEqual(['counts_from_tomorrow']);
  expect(codes({state:'unread',lastBaseCents:usd(200)})).toEqual(['based_on_last_known']);
  expect(codes({state:'no_money',startCents:usd(1000)})).toEqual(['based_on_planned_start']);
  expect(codes(read(1000))).toEqual([]);
 });
 it('Orbit’s answer always decides, and a disagreement is flagged',()=>{
  const page=checkLimits({ask_tx:fixed(250),per_tx:share(10)},read(2000),CAPS);
  expect(decide('ask_tx',page)).toEqual({key:'ask_tx',source:'page',refused:false,code:undefined,differs:false});
  expect(decide('ask_tx',page,{key:'ask_tx',accepted:false,code:'ask_above_limit'})).toEqual({key:'ask_tx',source:'orbit',refused:true,code:'ask_above_limit',differs:true});
  expect(decide('ask_tx',page,{key:'ask_tx',accepted:true})).toMatchObject({source:'orbit',refused:false,differs:false});
 });
});

const MARKETS=['BTC','ETH','SOL','kPEPE','PEPE2','HYPE','PURR','ETHFI','LINK'].map(symbol=>({symbol}));
describe('markets',()=>{
 it('finds by symbol first, then by name, in Hyperliquid’s order inside each group',()=>{
  expect(searchMarkets(MARKETS,'eth',[]).hits.map(h=>[h.symbol,h.match])).toEqual([['ETH','exact'],['ETHFI','prefix']]);
  expect(searchMarkets(MARKETS,' Bitcoin ',[]).hits.map(h=>h.symbol)).toEqual(['BTC']);
  expect(searchMarkets(MARKETS,'hyperliquid',[]).hits.map(h=>h.symbol)).toEqual(['HYPE']);
  expect(searchMarkets(MARKETS,'chain',[]).hits.map(h=>h.symbol)).toEqual(['LINK']);
  expect(searchMarkets(MARKETS,'pepe',['kPEPE']).hits).toEqual([{symbol:'kPEPE',match:'exact',chosen:true,thousandOf:'PEPE'},{symbol:'PEPE2',match:'prefix',chosen:false}]);
  expect(searchMarkets(MARKETS,'',[]).code).toBe('all');
  expect(searchMarkets(MARKETS,'NVDA',[])).toEqual({code:'no_match',hits:[]});
 });
 it('takes the most per wallet from Orbit and never guesses it',()=>{
  expect(toggleMarket(MARKETS,['BTC'],'ETH',2)).toEqual({code:'added',chosen:['BTC','ETH']});
  expect(toggleMarket(MARKETS,['BTC','ETH'],'SOL',2)).toEqual({code:'limit_reached',chosen:['BTC','ETH']});
  expect(toggleMarket(MARKETS,['BTC','ETH'],'ETH',2)).toEqual({code:'removed',chosen:['BTC']});
  expect(toggleMarket(MARKETS,['BTC'],'ETH',null)).toEqual({code:'limit_unknown',chosen:['BTC']});
  expect(toggleMarket(MARKETS,['BTC'],'BTC',null)).toEqual({code:'removed',chosen:[]});
  expect(toggleMarket(MARKETS,[],'NVDA',64).code).toBe('not_listed');
  expect(roomLeft(['BTC'],64)).toBe(63);expect(roomLeft(['BTC'],null)).toBeNull();
 });
 it('has no market bound written into the code',async()=>{
  const {readFileSync}=await import('node:fs');
  for(const f of ['markets.ts','limits.ts','address.ts'])expect(readFileSync(new URL(f,import.meta.url),'utf8')).not.toMatch(/\b64\b/);
 });
});
