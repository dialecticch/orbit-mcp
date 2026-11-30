import type { PortfolioSnapshot } from '../portfolioModel';
// Snapshot used only by tests and the isolated visual fixture.
export const approvedPortfolio: PortfolioSnapshot = {
  safe:'preview-safe',chain:'base',as_of:'2026-09-11T10:00:00Z',block:1,data_age_seconds:0,
  nav:{amount:'77.24',currency:'USD',decimals:6},warnings:[],
  positions:[
    {position_id:'collateral',label:'Morpho · cbETH',description:'',value:'40.13',valuation_source:'accounting_instruction',is_debt:false,group_id:'0',protocol:'morpho',exposure_raw:'40130000',quantity:'0.01068',quantity_unit:'cbETH',holding_id:'verified-market-a',holding_label:'Leveraged ETH'},
    {position_id:'debt',label:'Morpho · USDC',description:'',value:'21',valuation_source:'accounting_instruction',is_debt:true,group_id:'0',protocol:'morpho',exposure_raw:'-21000000',quantity:'21',quantity_unit:'USDC',holding_id:'verified-market-a',holding_label:'Leveraged ETH'},
  ],
  idle_balances:[
    {token:'SPCXc',amount:'0.22521045',address:'0x1111111111111111111111111111111111111111',value:'33.61',quantity_unit:'SPCXc'},
    {token:'NVDAc',amount:'0.05354105',address:'0x2222222222222222222222222222222222222222',value:'11.77',quantity_unit:'NVDAc'},
    {token:'GOOGLc',amount:'0.0353306',address:'0x3333333333333333333333333333333333333333',value:'11.73',quantity_unit:'GOOGLc'},
    {token:'USDC',amount:'1.00',address:'0x4444444444444444444444444444444444444444',value:'1',quantity_unit:'USDC'},
  ],
};
