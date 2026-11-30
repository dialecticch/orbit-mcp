import {settingsGroupOf,type OwnerRoute,type OwnerSection,type SafeScope,type SettingsItem} from './ownerNavigation';

export function mainSectionRoute(page:OwnerSection,scope?:SafeScope):OwnerRoute {
 return {page,...(scope&&page!=='activity'?{scope}:{})};
}
export function mandateReviewRoute(scope:SafeScope,id:string,from:'risk'|'watchdog'):OwnerRoute {
 return {page:'settings',group:'approvals',item:'mandate-proposals',scope,review:{kind:'proposal',id},returnTo:from==='watchdog'?{page:'settings',group:'protection',item:'watchdog',scope}:{page:'settings',group:'permissions',item:'mandate',scope}};
}
export function paidPackagesRoute(scope:SafeScope):OwnerRoute {
 return {page:'settings',group:'packages',item:'catalog',scope,packageFilter:'paid'};
}
/** Settings routes by item; the group is derived so callers cannot pair them wrongly. */
export function settingsRoute(item:SettingsItem,scope?:SafeScope,extra:Partial<OwnerRoute>={}):OwnerRoute {
 return {page:'settings',group:settingsGroupOf(item),item,...(scope?{scope}:{}),...extra};
}
