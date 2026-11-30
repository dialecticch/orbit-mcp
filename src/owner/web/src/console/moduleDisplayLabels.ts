import {consoleCall,getModuleSettings,type ModuleSnapshot} from '../api';
export function tokenLabel(value:unknown):string|null {
 return typeof value==='string'&&value.trim().length>0&&value.length<=80&&!/[\u0000-\u001f\u007f\u202a-\u202e\u2066-\u2069]/.test(value)?value.trim():null;
}
export function swapperLabel(id:number,mappings:Record<string,number>):string {
 const names=Object.entries(mappings).filter(([,value])=>value===id).map(([name])=>name);
 if(names.length!==1)return `Unidentified swapper · ID ${id}`;
 const label=({kyber:'Kyber'} as Record<string,string>)[names[0]];
 return label?`${label} · ID ${id}`:`${tokenLabel(names[0])??'Unidentified swapper'} · ID ${id}`;
}
function sameModule(a:ModuleSnapshot,b:ModuleSnapshot):boolean {
 return a.machine===b.machine&&a.chain===b.chain&&a.chain_id===b.chain_id&&a.safe.toLowerCase()===b.safe.toLowerCase()&&a.module.toLowerCase()===b.module.toLowerCase();
}
export async function readFeedLabels(snapshot:ModuleSnapshot):Promise<Record<string,string>> {
 const balances=await consoleCall<{safe:string;balances:{address:string;symbol:string|null}[]}>('get_balances',{safe:snapshot.machine,fresh:true});
 const current=await getModuleSettings(snapshot.machine);
 if(balances.safe!==snapshot.machine||!current.snapshot||!sameModule(current.snapshot,snapshot))throw new Error('Feed label scope changed. Refresh this wallet.');
 if(!Array.isArray(balances.balances))throw new Error('Token labels unavailable.');
 const labels:Record<string,string>={};
 for(const row of balances.balances){const label=tokenLabel(row.symbol);if(/^0x[0-9a-f]{40}$/i.test(row.address)&&label)labels[row.address.toLowerCase()]=label;}
 return labels;
}
