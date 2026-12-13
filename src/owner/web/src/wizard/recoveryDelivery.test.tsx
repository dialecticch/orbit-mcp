import { describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import { RecoveryBackup } from './RecoveryBackup';
import { copyRecoveryPart, prepareRecovery, recoveryBlob, recoveryPart } from './recoveryDelivery';
const bundle = {format:'makinax-recovery-v1',keys:['operator','guardian'].map((role,i)=>({role,address:`0x${String(i+1).repeat(40)}`,keystore:{version:3,crypto:{ciphertext:`synthetic-${role}`}},passphrase:`disposable-${role}-test-passphrase`}))};
const bytes = JSON.stringify(bundle,null,2);
const response = () => new Response(bytes,{headers:{'x-recovery-id':'disposable-delivery'}});
describe('private recovery delivery',()=>{
  it('copies each exact component and downloads the complete original bundle',async()=>{
    const request=vi.fn().mockResolvedValue(response());
    const delivery=await prepareRecovery('synthetic-token',request);
    expect(request).toHaveBeenCalledWith('/api/recovery/download',{method:'POST',headers:{Authorization:'Bearer synthetic-token','Content-Type':'application/json'},body:'{}',cache:'no-store'});
    const clipboard={writeText:vi.fn().mockResolvedValue(undefined)};
    for(const role of ['operator','guardian'] as const){
      const entry=bundle.keys.find(k=>k.role===role)!;
      await copyRecoveryPart(delivery,role,'keystore',clipboard);
      expect(JSON.parse(clipboard.writeText.mock.lastCall![0])).toEqual(entry.keystore);
      await copyRecoveryPart(delivery,role,'passphrase',clipboard);
      expect(clipboard.writeText.mock.lastCall![0]).toBe(entry.passphrase);
    }
    expect(await recoveryBlob(delivery).text()).toBe(bytes);
    expect(JSON.parse(await recoveryBlob(delivery).text()).keys).toHaveLength(2);
  });
  it('refuses unauthorized and incomplete responses without exposing their bodies',async()=>{
    const denied=vi.fn().mockResolvedValue(new Response('secret-error-content',{status:401}));
    await expect(prepareRecovery('synthetic-token',denied)).rejects.toThrow('Could not prepare credentials. Try again.');
    for(const bad of [null,{format:bundle.format,keys:[]},{...bundle,keys:[bundle.keys[0],bundle.keys[0]]},{...bundle,keys:[{...bundle.keys[0],passphrase:''},bundle.keys[1]]}]){
      await expect(prepareRecovery('token',vi.fn().mockResolvedValue(new Response(JSON.stringify(bad),{headers:{'x-recovery-id':'test'}})))).rejects.toThrow('The backup is incomplete');
    }
  });
  it('accepts the agent key alone when the protection wallet is kept on another device',async()=>{
    const operatorOnly=JSON.stringify({...bundle,keys:[bundle.keys[0]]});
    const delivery=await prepareRecovery('token',vi.fn().mockResolvedValue(new Response(operatorOnly,{headers:{'x-recovery-id':'test'}})));
    expect(recoveryPart(delivery,'operator','passphrase')).toBe(bundle.keys[0].passphrase);
    expect(()=>recoveryPart(delivery,'guardian','passphrase')).toThrow('unavailable');
  });
  it('reports clipboard refusal with no secret content and never copies implicitly',async()=>{
    const delivery=await prepareRecovery('token',vi.fn().mockResolvedValue(response()));
    const clipboard={writeText:vi.fn().mockRejectedValue(new Error('sensitive provider detail'))};
    await expect(copyRecoveryPart(delivery,'operator','passphrase',clipboard)).rejects.toThrow('Could not copy. Download the backup instead.');
    await expect(copyRecoveryPart(delivery,'operator','keystore',undefined)).rejects.toThrow('Clipboard unavailable');
    const guardianOnly={id:'test',bytes:JSON.stringify({...bundle,keys:[bundle.keys[1]]})};
    expect(()=>recoveryPart(guardianOnly,'operator','passphrase')).toThrow('unavailable');
  });
  it('renders masked individual copy controls without fetching, secrets or a preparation step',()=>{
    const fetchSpy=vi.spyOn(globalThis,'fetch');
    const html=renderToStaticMarkup(<RecoveryBackup/>);
    expect(fetchSpy).not.toHaveBeenCalled();
    expect((html.match(/aria-label="Copy /g)||[])).toHaveLength(4);
    expect(html).toContain('Paste into your password manager.');
    expect(html).toContain('Download backup');
    expect(html).not.toContain('Continue');
    for(const key of bundle.keys){expect(html).not.toContain(key.passphrase);expect(html).not.toContain(key.keystore.crypto.ciphertext);}
    fetchSpy.mockRestore();
  });
});
