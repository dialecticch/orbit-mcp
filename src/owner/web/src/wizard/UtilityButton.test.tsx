import {create,act} from 'react-test-renderer';
import {expect,it,vi} from 'vitest';
import {UtilityButton} from './UtilityButton';
it('keeps the utility name, hover hint, keyboard button semantics and callback',async()=>{
 const onClick=vi.fn();let view!:ReturnType<typeof create>;
 await act(async()=>{view=create(<UtilityButton icon="refresh" onClick={onClick}>Check balance</UtilityButton>);});
 const button=view.root.findByType('button');
 expect(button.props['aria-label']).toBe('Check balance');expect(button.props.title).toBe('Check balance');expect(button.props.type).toBe('button');expect(button.props['data-icon']).toBe('refresh');
 await act(async()=>button.props.onClick());expect(onClick).toHaveBeenCalledOnce();
 await act(async()=>view.update(<UtilityButton icon="refresh" disabled onClick={onClick}>Checking balance</UtilityButton>));
 expect(view.root.findByType('button').props.disabled).toBe(true);
 await act(async()=>view.unmount());
});
