// Development-only fixture for Changes to approve. Every API call stays in this page.
import { createRoot } from 'react-dom/client';
import { ChangesPage, type TrayRead } from './console/ChangesPage';
import { trayPlan } from './console/changesModel';
import type { ChangePlan, PendingChanges } from './contracts/v015';
import type { SafeScope } from './console/ownerNavigation';
import './styles.css';
import './quiet.css';
import './blocks/blocks.css';
import './console/shell.css';
import './console/ui/v15.css';
const address=(n:string)=>'0x'+n.repeat(40), hash=(n:string)=>'0x'+n.repeat(64);
const base:SafeScope={safe:'base-safe',chain:'base',chainId:8453,address:address('1')};
const safes=[{name:base.safe,chain:'base',safe:base.address,module:address('3')}];
const pending:PendingChanges={mandate:[],checkouts:[{safe:base.safe,network:'base',chain_id:8453,revision:3,digest:hash('a'),items:[{item_id:'i-pkg',kind:'permission_root'}],review_id:null,proposal_status:null}],total:1};
const plan:ChangePlan={pending_total:1,steps:[
 {id:'s1',kind:'safe_transaction',network:'base',safe:base.safe,title:'Approve in your Base Safe app',after:[],reason_code:'checkout_draft',state:'active',registration:'registered',items:[{source:'checkout',item_id:'i-pkg',label:'permission_root',before:null,after:null}]},
 {id:'s2',kind:'local',network:'base',safe:base.safe,title:'Finishing on Base',after:['s1'],reason_code:'finalize_checkout',state:'pending',items:[]},
]};
const params=new URLSearchParams(location.search);
document.documentElement.dataset.theme=params.get('theme')??'light';
window.fetch=async()=>new Response(JSON.stringify({error:'sample'}),{status:404,headers:{'Content-Type':'application/json'}});
const read=async():Promise<TrayRead>=>({pending,plan:trayPlan(pending,plan),partial:false});
createRoot(document.getElementById('root')!).render(<div className="owner-portfolio op-app v15 v-shell"><nav className="v-side" aria-label="Sample"/><div className="v-main op-content"><main id="page" className="v-content">
 <ChangesPage scopes={[base]} safes={safes} proposals={[]} navigate={()=>{}} read={read}/>
</main></div></div>);
