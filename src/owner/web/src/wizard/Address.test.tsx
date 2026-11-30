import {renderToStaticMarkup} from 'react-dom/server';
import {expect,it} from 'vitest';
import {Address,AddressText,addressUrl} from './Address';
const address='0x'+'1'.repeat(40);
it.each([[1,'etherscan.io'],[8453,'basescan.org'],[999,'hyperevmscan.io']])('links full addresses to the explorer for chain %s',(chain,host)=>{
 expect(addressUrl(chain,address)).toBe(`https://${host}/address/${address}`);
 const html=renderToStaticMarkup(<Address value={address} label="Safe" chain={chain}/>);
 expect(html).toContain(`href="https://${host}/address/${address}"`);
 expect(html).toContain(`>${address}</a>`);
 expect(html).toContain('Copy safe address');
 expect(html).toContain('rel="noopener noreferrer"');
});
it('does not invent explorer links for unknown chains, invalid addresses or transaction hashes',()=>{
 expect(addressUrl('unknown',address)).toBeNull();
 expect(addressUrl(8453,'0x123')).toBeNull();
 expect(renderToStaticMarkup(<AddressText text={'0x'+'a'.repeat(64)} chain={8453}/>)).not.toContain('<a');
});
