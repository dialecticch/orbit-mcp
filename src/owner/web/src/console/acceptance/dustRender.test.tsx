import {renderToStaticMarkup} from 'react-dom/server';
import {it} from 'vitest';
import {PortfolioView} from '../PortfolioPanel';
import {globalPortfolioModel,type GlobalPortfolioSnapshot} from '../portfolioModel';
import {approvedPortfolio} from '../__fixtures__/portfolio';
const safe='0x'+'2'.repeat(40);
const fresh={observed_at_ms:1_700_000_000_000-60_000,source_time_ms:null,freshness:'fresh'};
const quote={quote_token:0,quote_token_id:'0x06',quote_contract:'0x'+'7'.repeat(40),module:'0x'+'8'.repeat(40),usd_per_quote_unit:'1.00',block:1,block_hash:'0x'+'0'.repeat(64),observed_at_ms:1,source:'configured_module_oracle_reference_usd'};
it('print dust render',()=>{
 const acc={account:{address:safe,kind:'master'},mode:'default',mode_issues:[],combined_nav_usd:null,aggregation_status:'separate_surfaces_unreconciled',quote_usd:quote,
  spot:{rows:[{token:0,coin:'USDC',total_units:'0.3',held_units:'0',value_usd:'0.30'}],complete:true,issues:[],provenance:fresh},
  native_perps:{positions:{rows:[],complete:true,issues:[],provenance:{...fresh,source_time_ms:1}},reported_equity_usd:'0.10',withdrawable_usd:'0.10',margin_used_usd:'0',counts_toward_nav:true,equity_check:{status:'agrees',precompile_usd:'0.1',block:100}}};
 const doc:GlobalPortfolioSnapshot={safes:[{...structuredClone(approvedPortfolio),safe:'alpha',chain_id:8453,safe_address:'0x'+'1'.repeat(40),accounting_basis:'oracle_reference_usd'}],global:{chain_allocation:{status:'available',scope:'all_configured_safes',currency:'USD',reason:null,chains:[{chain:'base',chain_id:8453,value:'77.24'}]}},core_accounts:[{safe:'hyper',safe_address:safe,chain_id:999,source:'x',issues:[],accounts:[acc as never]}]};
 const g=globalPortfolioModel(doc);
 const html=renderToStaticMarkup(<PortfolioView snapshot={g.snapshots[0]} aggregate={g}/>);
 const text=html.replace(/<[^>]+>/g,' | ').replace(/\s+/g,' ');
 const i=text.indexOf('Positions');
 console.log('DUST_RENDER '+text.slice(i,i+900));
 console.log('DUST_NAV '+String(g.nav)+' warnings='+JSON.stringify(g.warnings));
});
