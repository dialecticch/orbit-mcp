import {renderToStaticMarkup} from 'react-dom/server';
import {expect,it} from 'vitest';
import {PreparationProgress} from './Working';
// While add-network waits for gas, a step that can't be read while an earlier one is still open is simply up next; it reads
// unknown only once it is the open step.
const st=(id:string,kind:string,extra={})=>({id,label:id,authority:'auto',receipt:null,status:{kind,...extra}}) as never;
it('an unreadable step after one still waiting reads Up next, with no question mark',()=>{
 const operator=st('operator_ready','waiting',{actor:'kit'});
 const html=renderToStaticMarkup(<PreparationProgress stage={operator} stages={[st('collect_inputs','done'),operator,st('safe_deployed','pending'),st('proposer_set','could_not_observe',{actor:'kit'})]}/>);
 expect(html).not.toContain('Status unavailable');
 expect(html).not.toContain('>?<');
});
