import {create} from 'react-test-renderer';
import {expect,it} from 'vitest';
import {Proposer} from './Proposer';
import type {Stage} from './types';
const stage={id:'proposer_set',status:{kind:'waiting',actor:'user',on:'x'}} as unknown as Stage;
it('asks for a wallet approval and never sends the owner to Safe settings',()=>{
 const view=create(<Proposer stage={stage} safe={'0x'+'1'.repeat(40)} operator={'0x'+'2'.repeat(40)} owners={{operatorIsOwner:false,humanOwnerCount:1}} approve={<button>Approve with your approval key</button>}/>);
 const text=JSON.stringify(view.toJSON());
 expect(text).toContain('Approve Orbit’s proposal key once');
 expect(text).toContain('Approve with your approval key');
 for(const gone of ['Safe settings','Add proposer','settings/setup'])expect(text).not.toContain(gone);
 expect(view.root.findAllByType('a')).toEqual([]);
});
