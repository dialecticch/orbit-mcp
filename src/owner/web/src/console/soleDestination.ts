import type {NavigationIssue,OwnerRoute,SafeScope} from './ownerNavigation';
/** When the only open question is the destination and exactly one wallet fits, the page continues with it by itself. */
export function soleDestination(route:OwnerRoute,issues:readonly NavigationIssue[],scopes:readonly SafeScope[]):OwnerRoute|null {
 const j=route.journey;
 if(j?.kind!=='add-chain'||!issues.length||!issues.every(i=>i.code==='destination_selection_required'))return null;
 const fits=scopes.filter(s=>s.chain===j.destination?.chain&&!s.notConfirmed);
 if(fits.length!==1)return null;
 const scope=fits[0];
 return {...route,scope,journey:{...j,destination:{chain:scope.chain,chainId:scope.chainId,scope}}};
}
