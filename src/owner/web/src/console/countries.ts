// The country a person types is never cut to its first two letters ("Austria" is not AU). Names and two-letter codes
// are read exactly; anything else is no country, so nothing is sent until it is one.
//
// The codes are a fixed list: the 249 officially assigned ISO 3166-1 alpha-2 codes, written out here and never taken
// from the browser. The browser only supplies the names shown for these codes. Its own list also names codes that are
// no longer countries (SU, ZR, FX, UK, DY, HV, YU, TP …); built from it, "Russia" was sent as SU. The same list, in the
// same order, is in src/countries.rs; a test there reads this file and fails when the two differ.
export const ASSIGNED_CODES:readonly string[]=[
  'AD','AE','AF','AG','AI','AL','AM','AO','AQ','AR','AS','AT','AU','AW','AX','AZ',
  'BA','BB','BD','BE','BF','BG','BH','BI','BJ','BL','BM','BN','BO','BQ','BR','BS','BT','BV','BW','BY','BZ',
  'CA','CC','CD','CF','CG','CH','CI','CK','CL','CM','CN','CO','CR','CU','CV','CW','CX','CY','CZ',
  'DE','DJ','DK','DM','DO','DZ',
  'EC','EE','EG','EH','ER','ES','ET',
  'FI','FJ','FK','FM','FO','FR',
  'GA','GB','GD','GE','GF','GG','GH','GI','GL','GM','GN','GP','GQ','GR','GS','GT','GU','GW','GY',
  'HK','HM','HN','HR','HT','HU',
  'ID','IE','IL','IM','IN','IO','IQ','IR','IS','IT',
  'JE','JM','JO','JP',
  'KE','KG','KH','KI','KM','KN','KP','KR','KW','KY','KZ',
  'LA','LB','LC','LI','LK','LR','LS','LT','LU','LV','LY',
  'MA','MC','MD','ME','MF','MG','MH','MK','ML','MM','MN','MO','MP','MQ','MR','MS','MT','MU','MV','MW','MX','MY','MZ',
  'NA','NC','NE','NF','NG','NI','NL','NO','NP','NR','NU','NZ',
  'OM',
  'PA','PE','PF','PG','PH','PK','PL','PM','PN','PR','PS','PT','PW','PY',
  'QA',
  'RE','RO','RS','RU','RW',
  'SA','SB','SC','SD','SE','SG','SH','SI','SJ','SK','SL','SM','SN','SO','SR','SS','ST','SV','SX','SY','SZ',
  'TC','TD','TF','TG','TH','TJ','TK','TL','TM','TN','TO','TR','TT','TV','TW','TZ',
  'UA','UG','UM','US','UY','UZ',
  'VA','VC','VE','VG','VI','VN','VU',
  'WF','WS',
  'YE','YT',
  'ZA','ZM','ZW',
];
const CODES=new Set(ASSIGNED_CODES);
let names:Intl.DisplayNames|null=null;
try{names=new Intl.DisplayNames(['en'],{type:'region'});}catch{names=null;}
/** The browser's name for an assigned code; the code itself when it has none. */
const shown=(code:string):string=>{
  let name:string|undefined;try{name=names?.of(code);}catch{name=undefined;}
  return name&&name!==code&&!/unknown/i.test(name)?name:code;
};
export const COUNTRIES:{code:string;name:string}[]=ASSIGNED_CODES.map(code=>({code,name:shown(code)})).sort((x,y)=>x.name.localeCompare(y.name));
const fold=(s:string)=>s.trim().toLowerCase().normalize('NFD').replace(/[\u0300-\u036f]/g,'').replace(/^the\s+/,'').replace(/[.’']/g,'').replace(/\s+/g,' ');
const BY_NAME=new Map(COUNTRIES.filter(c=>c.name!==c.code).map(c=>[fold(c.name),c.code]));
// Other names people type for one country, and the names browsers disagree on. Each one names exactly one country; a
// name that could mean two ("Korea", "Congo") is not here and is asked again.
export const ALIASES:Record<string,string>={'usa':'US','united states':'US','united states of america':'US','america':'US',
  'uk':'GB','united kingdom':'GB','great britain':'GB','britain':'GB','england':'GB','scotland':'GB','wales':'GB','northern ireland':'GB',
  'holland':'NL','deutschland':'DE','schweiz':'CH','suisse':'CH','svizzera':'CH','osterreich':'AT','espana':'ES','italia':'IT','france':'FR',
  'czech republic':'CZ','czechia':'CZ','uae':'AE','south korea':'KR','north korea':'KP','russia':'RU','russian federation':'RU',
  'congo - kinshasa':'CD','congo-kinshasa':'CD','congo kinshasa':'CD','dr congo':'CD','drc':'CD','democratic republic of the congo':'CD','democratic republic of congo':'CD',
  'congo - brazzaville':'CG','congo-brazzaville':'CG','congo brazzaville':'CG','republic of the congo':'CG',
  'benin':'BJ','burkina faso':'BF','serbia':'RS','timor-leste':'TL','timor leste':'TL','east timor':'TL',
  'turkey':'TR','turkiye':'TR','ivory coast':'CI','cote divoire':'CI','myanmar':'MM','burma':'MM','hong kong':'HK','macau':'MO','macao':'MO',
  'vietnam':'VN','laos':'LA','syria':'SY','iran':'IR','palestine':'PS','vatican':'VA','vatican city':'VA','cape verde':'CV','cabo verde':'CV',
  'eswatini':'SZ','swaziland':'SZ','north macedonia':'MK','macedonia':'MK','bosnia':'BA','bosnia and herzegovina':'BA','moldova':'MD','tanzania':'TZ','bolivia':'BO','venezuela':'VE','brunei':'BN'};
/** The two-letter code for a typed country name or code, or null. Only an assigned code is ever returned. */
export function countryCode(v:string):string|null{
  const f=fold(v);
  const code=ALIASES[f]??(/^[a-z]{2}$/.test(f)?f.toUpperCase():BY_NAME.get(f))??null;
  return code&&CODES.has(code)?code:null;
}
/** The name shown for a code; the code itself when no name is known. */
export function countryName(code:string):string{
  return COUNTRIES.find(c=>c.code===code.toUpperCase())?.name??code;
}
