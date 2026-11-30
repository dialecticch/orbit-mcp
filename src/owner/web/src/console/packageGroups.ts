import type {PackageRow} from './PackagesPanel';
export interface PackageGroup {id:string;label:string;packages:PackageRow[]}
/** Owner-facing names; the page shows these, while the signed manifest keeps the curator's own name. */
export const OWNER_PACKAGE_NAMES: Record<string,string> = {"dialectic/starter-kit":"Starter Kit", "dialectic/basic-ops-subscribe":"Subscription Payment Rail", "dialectic/gas-top-up":"Gas Top Up", "dialectic/erc20-transfers":"Token Transfers"};
export function packageGroups(rows:PackageRow[],safe:string|null,query:string,filter:string,returningId?:string):PackageGroup[] {
 const groups:PackageGroup[]=[{id:'basic',label:'Basic',packages:[]},{id:'pro',label:'Pro',packages:[]},{id:'free',label:'Free packages',packages:[]},{id:'unknown',label:'Other package access',packages:[]}];
 for(const row of rows){
  const matches=`${row.name} ${OWNER_PACKAGE_NAMES[row.package_id]??''} ${row.package_id} ${(row.asset_universe??[]).join(' ')} ${row.curator.id}`.toLowerCase().includes(query.toLowerCase());
  const included=filter==='paid'?row.requires_paid_entitlement===true:filter==='installed'?!!safe&&row.installed_on.includes(safe):filter==='updates'?!!safe&&row.installed_on.includes(safe)&&row.update_available:filter==='all';
  if(row.package_id!==returningId&&(!matches||!included))continue;
  const id=row.requires_paid_entitlement===false?'free':row.requires_paid_entitlement===true&&['basic','pro'].includes(row.access_min_tier??'')?row.access_min_tier!:'unknown';
  groups.find(g=>g.id===id)!.packages.push(row);
 }
 return groups.filter(g=>g.packages.length);
}
