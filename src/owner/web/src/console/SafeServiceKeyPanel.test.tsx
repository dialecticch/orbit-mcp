import {afterEach, describe, expect, it, vi} from 'vitest';
import {renderToStaticMarkup} from 'react-dom/server';
import {SafeServiceKeyPanel, serviceKeyStatus} from './SafeServiceKeyPanel';
import {getSafeServiceSettings, saveSafeServiceSettings, type SafeServiceSettings} from '../api';

const status:SafeServiceSettings={configured:true,source:'managed',editable:true,revision:'independent-revision',origin:'https://api.safe.global',verification:'not_checked'};
afterEach(()=>vi.unstubAllGlobals());
describe('private Safe-service setting',()=>{
  it('distinguishes configuration from verification and renders no saved secret',()=>{
    expect(serviceKeyStatus(status)).toBe('Set');
    expect(serviceKeyStatus({...status,source:'environment',editable:false})).toBe('Set by your host');
    expect(serviceKeyStatus({...status,configured:false,source:'none'})).toBe('Not set');
    const html=renderToStaticMarkup(<SafeServiceKeyPanel/>);
    expect(html).toContain('Reading settings…');
    // The free-key link, once, in the panel's own sentence.
    expect(html).toContain('href="https://developer.safe.global/api-keys"');
    expect(html).toContain('raises Safe’s service limits');
    expect(html).not.toContain('value=');
    expect(html).not.toContain('Preview response');
  });
  it('keeps credential changes in authenticated uncached POST bodies with revision guards',async()=>{
    const fetch=vi.fn(async()=>new Response(JSON.stringify(status),{status:200}));
    vi.stubGlobal('fetch',fetch);
    await getSafeServiceSettings();
    await saveSafeServiceSettings({action:'set',revision:'independent-revision',origin:'https://api.safe.global',api_key:'DISPOSABLE-UI'});
    await saveSafeServiceSettings({action:'remove',revision:'after-save'});
    for(const args of fetch.mock.calls as unknown as [string,RequestInit][]) {
      expect(args[0]).toBe('/api/settings/safe-service');
      expect(args[0]).not.toContain('DISPOSABLE');
      expect(args[1].cache).toBe('no-store');
      expect(args[1].headers).toHaveProperty('Authorization');
    }
    const calls=fetch.mock.calls as unknown as [string,RequestInit][];
    expect(calls[1][1].method).toBe('POST');
    expect(JSON.parse(calls[1][1].body as string)).toEqual({action:'set',revision:'independent-revision',origin:'https://api.safe.global',api_key:'DISPOSABLE-UI'});
    expect(JSON.parse(calls[2][1].body as string)).toEqual({action:'remove',revision:'after-save'});
  });
});

describe('X5: Safe settings say whether the agent can propose', () => {
  it('answers yes / no / unknown only from an owner-verified, complete page for this Safe', async () => {
    const {agentProposal}=await import('./SafeSettingsPanel');
    const agent='0x'+'a'.repeat(40);
    const base={onchain:{operator:{address:agent}},proposers:{status:'observed',rows:[],complete:true,offset:0},proposer_owner_check:'current_owners_verified',queried_delegator:null} as unknown as Parameters<typeof agentProposal>[0];
    expect(agentProposal(base)).toBe('no');
    expect(agentProposal({...base,proposers:{...base.proposers,rows:[{delegate:agent.toUpperCase().replace('0X','0x'),delegator:'0x'+'b'.repeat(40),label:'',safe:null}]}})).toBe('yes');
    expect(agentProposal({...base,proposers:{...base.proposers,complete:false}})).toBe('unknown');
    expect(agentProposal({...base,proposer_owner_check:'owner_membership_unknown'})).toBe('unknown');
    expect(agentProposal({...base,proposers:{...base.proposers,status:'unknown'}})).toBe('unknown');
    expect(agentProposal({...base,onchain:{operator:{address:null}}} as unknown as Parameters<typeof agentProposal>[0])).toBe('unknown');
  });
});
