// Rules page logic, without any look. Every result is a reason code; the words are still with the owner.
export {addressShape,checkReceivingAddress,differences,type AddressCode,type AddressResult,type KnownWallet} from './address';
export {checkLimits,convert,conversionBase,decide,parseLimit,worth,type Amount,type Balance,type Basis,type Caps,type Limit,type LimitCode,type LimitFinding,type LimitKey,type OrbitVerdict,type ParseCode} from './limits';
export {ALSO_KNOWN_AS,roomLeft,searchMarkets,toggleMarket,type Market,type MarketHit,type MatchKind,type SearchCode,type ToggleCode} from './markets';
