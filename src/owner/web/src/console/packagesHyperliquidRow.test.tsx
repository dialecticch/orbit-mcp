// Packages: the row "Orbit's signer on your Hyperliquid account" opens that wallet's Hyperliquid settings, where its
// controls live (one home for the signer; the Packages row only links there). Nothing is sent from the row.
import {act,create} from 'react-test-renderer';
import {expect,it,vi} from 'vitest';
vi.mock('../api',async orig=>({...(await orig<typeof import('../api')>()),consoleCall:vi.fn(),getBillingRead:vi.fn()}));
import type {PackageRow} from './PackagesPanel';
import {PackageDetailView} from './PackagesPage';
import {packagePositions,packageView} from './packagesModel';

const hl={safe:'hl-safe',chain:'hyperevm',chainId:999,address:'0x'+'9'.repeat(40)};
const row:PackageRow={package_id:'dialectic/perp-markets',version:'0.1.0',name:'Perp markets',curator:{id:'dialectic',pubkey:'k'},content_only:false,installed_on:['hl-safe'],update_available:false,chains:[999],access_min_tier:null,requires_paid_entitlement:false} as unknown as PackageRow;
const detail={
 installed_on:[{safe:'hl-safe',version:'0.1.0',update_available:false}],
 manifest:{chains:{'999':{positions:[
  {positionId:'1104',instructionKey:'hyperliquid-signer',vars:{label:'Orbit’s signer on your Hyperliquid account'}},
  {positionId:'1105',instructionKey:'hyperliquid-perp',vars:{label:'BTC perp'}},
 ]}}},
 declared_actions:{},
 tokens:[],
};
const props=(over:object={})=>({view:packageView(row,[hl]),detail,portfolio:null,rank:1,busy:false,note:null,onBack:()=>{},onAdd:()=>{},onUpdate:()=>{},onNeedsPlan:()=>{},onLimits:()=>{},onReview:()=>{},onPortfolio:()=>{},...over});
const buttons=(view:ReturnType<typeof create>)=>view.root.findAllByType('button').map(b=>b.children.join(''));

it('keeps the instruction key on each position',()=>{
 expect(packagePositions(detail).map(p=>p.instructionKey)).toEqual(['hyperliquid-signer','hyperliquid-perp']);
});

it('the Hyperliquid signer row opens that wallet’s Hyperliquid settings; other rows don’t',async()=>{
 const onHyperliquid=vi.fn(),consoleCall=(await import('../api')).consoleCall;
 let view!:ReturnType<typeof create>;
 await act(async()=>{view=create(<PackageDetailView {...(props({onHyperliquid}) as Parameters<typeof PackageDetailView>[0])}/>);});
 expect(buttons(view).filter(b=>b==='Open Hyperliquid')).toHaveLength(1);
 await act(async()=>view.root.findAllByType('button').find(b=>b.children.join('')==='Open Hyperliquid')!.props.onClick());
 expect(onHyperliquid).toHaveBeenCalledWith(hl);
 expect(consoleCall).not.toHaveBeenCalled();
});

it('shows no link where the package isn’t added to the wallet',async()=>{
 let view!:ReturnType<typeof create>;
 await act(async()=>{view=create(<PackageDetailView {...(props({onHyperliquid:vi.fn(),view:packageView({...row,installed_on:[]} as PackageRow,[hl])}) as Parameters<typeof PackageDetailView>[0])}/>);});
 expect(buttons(view)).not.toContain('Open Hyperliquid');
});
