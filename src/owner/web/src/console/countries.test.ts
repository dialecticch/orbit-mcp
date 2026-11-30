import {describe,expect,it} from 'vitest';
import {ALIASES,ASSIGNED_CODES,COUNTRIES,countryCode,countryName} from './countries';
// A typed name is never cut to its first two letters.
describe('countryCode',()=>{
  it('reads names exactly, never their first two letters',()=>{
    expect(countryCode('Austria')).toBe('AT');
    expect(countryCode('Germany')).toBe('DE');
    expect(countryCode('australia')).toBe('AU');
    expect(countryCode('  switzerland ')).toBe('CH');
    expect(countryCode('The Netherlands')).toBe('NL');
    expect(countryCode('UK')).toBe('GB');
    expect(countryCode('USA')).toBe('US');
    expect(countryCode('Österreich')).toBe('AT');
  });
  it('takes two-letter codes and refuses what is no country',()=>{
    expect(countryCode('at')).toBe('AT');
    expect(countryCode('de')).toBe('DE');
    expect(countryCode('Aus')).toBeNull();
    expect(countryCode('Vienna')).toBeNull();
    expect(countryCode('EU')).toBeNull();
    expect(countryCode('')).toBeNull();
  });
  // Each of these names maps, in the browser's own list, to a code that is no longer a country.
  it('sends the eight names that were sent under retired codes as their countries',()=>{
    const want:Record<string,string>={'Russia':'RU','Congo - Kinshasa':'CD','France':'FR','United Kingdom':'GB','Benin':'BJ','Burkina Faso':'BF','Serbia':'RS','Timor-Leste':'TL'};
    for(const [name,code] of Object.entries(want)){
      expect(countryCode(name),name).toBe(code);
      expect(countryCode(name.toUpperCase()),name).toBe(code);
      expect(countryCode(` ${name.toLowerCase()} `),name).toBe(code);
    }
  });
  it('holds exactly the 249 assigned codes, written out, and can produce no other',()=>{
    expect(ASSIGNED_CODES).toHaveLength(249);
    expect(new Set(ASSIGNED_CODES).size).toBe(249);
    expect([...ASSIGNED_CODES].sort()).toEqual([...ASSIGNED_CODES]);
    const assigned=new Set(ASSIGNED_CODES);
    // Retired, reserved and made-up codes: never a country, typed as a code or reached through a name.
    const NOT=['SU','ZR','FX','UK','DY','HV','YU','TP','AN','CS','DD','BU','NT','ZZ','EU','EZ','UN','QO','XA','XB','XK','AC','CP','DG','EA','IC','TA','CQ'];
    for(const c of NOT){expect(assigned.has(c),c).toBe(false);if(c!=='UK')expect(countryCode(c),c).toBeNull();}
    // "UK" is what people type for the United Kingdom; it is sent as GB, never as UK.
    expect(countryCode('UK')).toBe('GB');
    // Every pair of letters: a country only when it is on the list (UK aside, which is GB).
    const A='ABCDEFGHIJKLMNOPQRSTUVWXYZ';let taken=0;
    for(const a of A)for(const b of A){
      const got=countryCode(a+b);
      if(a+b==='UK')continue;
      if(got===null)expect(assigned.has(a+b),a+b).toBe(false);else{expect(got).toBe(a+b);expect(assigned.has(got)).toBe(true);taken++;}
    }
    expect(taken).toBe(249);
    // The list the field offers is those codes and nothing else, each once; so are the names it reads and the other names.
    expect(COUNTRIES.map(c=>c.code).sort()).toEqual([...ASSIGNED_CODES]);
    for(const c of COUNTRIES)expect(countryCode(c.name),c.name).toBe(c.code);
    for(const [name,code] of Object.entries(ALIASES)){expect(assigned.has(code),name).toBe(true);expect(countryCode(name),name).toBe(code);}
    // Every name this runtime gives any pair of letters: a retired code's name leads to an assigned code or to nothing.
    const names=new Intl.DisplayNames(['en'],{type:'region'});
    for(const a of A)for(const b of A){
      let name:string|undefined;try{name=names.of(a+b);}catch{name=undefined;}
      if(!name||name===a+b)continue;
      const got=countryCode(name);
      if(got!==null)expect(assigned.has(got),`${name} (${a+b})`).toBe(true);
    }
  });
  it('asks again for a name that could mean two countries',()=>{
    expect(countryCode('Korea')).toBeNull();
    expect(countryCode('Congo')).toBeNull();
    expect(countryCode('South Korea')).toBe('KR');
    expect(countryCode('Soviet Union')).toBeNull();
    expect(countryCode('Yugoslavia')).toBeNull();
  });
  it('names a code',()=>{
    expect(countryName('DE')).toBe('Germany');
    expect(countryName('at')).toBe('Austria');
  });
});
