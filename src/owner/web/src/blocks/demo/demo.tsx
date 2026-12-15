import {StrictMode,useState} from 'react';
import {createRoot} from 'react-dom/client';
import '../../console/ui/v15.css';
import {HoldingsTable,LineChart,NetworkIcon,Ring,Sparkline,Sunburst,markColor,type Holding,type LinePoint,type SunGroup,type TokenRef} from '../index';

/* Made-up data, round prices: HYPE $30, ETH $3,000, BTC $90,000. */
const T:Record<string,TokenRef>={
 USDC_H:{symbol:'USDC',chain:'hyperevm',address:'0xb88339CB7199b77E23DB6E890353E22632Ba630f'},
 USDC_B:{symbol:'USDC',chain:'base',address:'0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913'},
 USDC_E:{symbol:'USDC',chain:'ethereum',address:'0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48'},
 WETH:{symbol:'WETH',chain:'base',address:'0x4200000000000000000000000000000000000006'},
 WBTC:{symbol:'WBTC',chain:'ethereum',address:'0x2260FAC5E5542a773Aa44fBCfeDf7C193bc2C599'},
 HYPE:{symbol:'HYPE',chain:'hyperevm'},BTC:{symbol:'BTC',chain:'hyperliquid'},ETH:{symbol:'ETH',chain:'hyperliquid'},
 NVDA:{symbol:'NVDAc',chain:'base',address:'0x0000000000000000000000000000000000000001'},
 WST:{symbol:'wstETH',chain:'base',address:'0xc1cba3fcea344f92d9239c08c0568f6f2f0ee452'},
};
const TYPES=[{key:'dollars',label:'Dollars',color:'var(--c1)'},{key:'stocks',label:'Stocks',color:'var(--c4)'},{key:'crypto',label:'Crypto',color:'var(--c3)'},{key:'perps',label:'Perps',color:'var(--c5)'}];
const it=(key:string,label:string,detail:string,value:number,token:TokenRef)=>({key,label,detail,value,token,color:markColor(token)});
const GROUPS:SunGroup[]=[
 {...TYPES[0],items:[it('1','USDC','Morpho · HyperEVM',1240,T.USDC_H),it('2','USDC','Free · Hyperliquid',900,T.USDC_H),it('3','USDC','Morpho · Base',730,T.USDC_B),it('4','USDC','In your wallet · HyperEVM',620,T.USDC_H),it('5','USDC','Aave · Ethereum',440,T.USDC_E)]},
 {...TYPES[1],items:[it('n','NVDAc','In your wallet · Base',450,T.NVDA)]},
 {...TYPES[2],items:[it('w','WETH','In your wallet · Base',900,T.WETH),it('b','WBTC','In your wallet · Ethereum',540,T.WBTC),it('h','HYPE','In your wallet · HyperEVM',300,T.HYPE),it('s','wstETH','In your wallet · Base',210,T.WST)]},
 {...TYPES[3],items:[it('pb','BTC long','Size $1,800',600,T.BTC),it('pe','ETH short','Size $900',300,T.ETH)]},
];
const ROWS:Holding[]=[
 {id:'USDC',symbol:'USDC',token:T.USDC_B,type:'dollars',quantity:'3,930',protocol:'Morpho, Aave, Hyperliquid',position:'In 5 places',network:'HyperEVM, Base, Ethereum',chains:['hyperevm','base','ethereum'],value:3930,places:[
  {key:'1',protocol:'Morpho',position:'Lent out',network:'HyperEVM',quantity:'1,240',value:1240},{key:'2',protocol:'Hyperliquid',position:'Free',network:'Hyperliquid',quantity:'900',value:900},
  {key:'3',protocol:'Morpho',position:'Lent out',network:'Base',quantity:'730',value:730},{key:'4',position:'In your wallet',network:'HyperEVM',quantity:'620',value:620},{key:'5',protocol:'Aave',position:'Lent out',network:'Ethereum',quantity:'440',value:440}]},
 {id:'WETH',symbol:'WETH',token:T.WETH,type:'crypto',quantity:'0.3',position:'In your wallet',network:'Base',chains:['base'],value:900},
 {id:'BTC-Long',symbol:'BTC',side:'Long',token:T.BTC,type:'perps',quantity:'0.02',protocol:'Hyperliquid',position:'Perp at 3×',network:'Hyperliquid',chains:['hyperliquid'],value:600,extra:'Size $1,800 · Margin $600 · Profit +$45'},
 {id:'WBTC',symbol:'WBTC',token:T.WBTC,type:'crypto',quantity:'0.006',position:'In your wallet',network:'Ethereum',chains:['ethereum'],value:540},
 {id:'NVDAc',symbol:'NVDAc',token:T.NVDA,type:'stocks',quantity:'3',position:'In your wallet',network:'Base',value:450,approx:true,note:'Couldn’t read this just now. This is the last known value, from 09:41 today.'},
 {id:'HYPE',symbol:'HYPE',token:T.HYPE,type:'crypto',quantity:'10',position:'In your wallet',network:'HyperEVM',chains:['hyperevm'],value:300},
 {id:'ETH-Short',symbol:'ETH',side:'Short',token:T.ETH,type:'perps',quantity:'0.3',protocol:'Hyperliquid',position:'Perp at 3×',network:'Hyperliquid',chains:['hyperliquid'],value:300,extra:'Size $900 · Margin $300 · Loss −$18'},
 {id:'wstETH',symbol:'wstETH',token:T.WST,type:'crypto',quantity:'0.06',position:'In your wallet',network:'Base',value:210},
 {id:'small',symbol:'Small balances',type:'crypto',position:'3 tokens, under $0.50 each',network:'HyperEVM',chains:['hyperevm'],value:.8,last:true},
 {id:'AERO',symbol:'AERO',token:{symbol:'AERO',chain:'base',address:'0x940181a94a35a4569e4529a3cdfb74e38fd98631'},type:'crypto',quantity:'120',position:'In your wallet',network:'Base',value:null,note:'There’s no price for this just now, so it isn’t in the total.'},
];
const POINTS:LinePoint[]=Array.from({length:85},(_,k)=>{
 const d=new Date(2026,11,8,9,41+k*120);
 return {label:d.toLocaleString('en-GB',{weekday:'short',hour:'2-digit',minute:'2-digit'}),value:Math.round((7700+k*2.4+Math.sin(k/5)*60+(k>40?60:0))*100)/100};
});

function Demo() {
 const [dark,setDark]=useState(false);
 document.documentElement.dataset.theme=dark?'dark':'light';
 return <main className="v15" style={{minHeight:'100vh',padding:'24px 16px'}}><div style={{maxWidth:1080,margin:'0 auto'}}>
  <p><button type="button" onClick={()=>setDark(d=>!d)}>{dark?'Light':'Dark'}</button> Made-up data.</p>
  <section className="v-card" style={{padding:24}}><h2>Total value</h2><LineChart points={POINTS} note="Deposits and withdrawals count too, so this isn’t profit."/></section>
  <section className="v-card" style={{padding:24,marginTop:16}}><h2>What you hold</h2><Sunburst groups={GROUPS} approx/></section>
  <section className="v-card" style={{padding:24,marginTop:16,display:'grid',gridTemplateColumns:'repeat(auto-fit,minmax(min(300px,100%),1fr))',gap:24}}>
   <Ring title="By type" parts={[{key:'wallet',label:'In your wallet',value:3580,color:'#6f8fd8'},{key:'earning',label:'Earning',value:2649,color:'#3fb08f'},{key:'trading',label:'Trading',value:1800,color:'#d39a3a'},{key:'way',label:'On its way',value:250,color:'#8a8a91'}]}/>
   <Ring title="By network" parts={[{key:'h',label:'HyperEVM',value:2400,color:'var(--g1)',mark:<NetworkIcon chain="hyperevm"/>},{key:'l',label:'Hyperliquid',value:1800,color:'#d39a3a',mark:<NetworkIcon chain="hyperliquid"/>},{key:'b',label:'Base',value:2750,color:'var(--g2)',mark:<NetworkIcon chain="base"/>},{key:'e',label:'Ethereum',value:980,color:'var(--g3)',mark:<NetworkIcon chain="ethereum"/>}]}/>
  </section>
  <section className="v-card" style={{padding:24,marginTop:16,maxWidth:420}}><h2>Overview: past week</h2><Sparkline points={POINTS} label="Past week" startCaption="$7,700 a week ago" endLabel="09:12"/></section>
  <section className="v-card" style={{padding:24,marginTop:16}}><HoldingsTable rows={ROWS} types={TYPES}/></section>
 </div></main>;
}
createRoot(document.getElementById('root')!).render(<StrictMode><Demo/></StrictMode>);
