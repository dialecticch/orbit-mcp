// The backup never holds setup up. Orbit says so with blocks_setup:false and asks for it after setup (ask_after_setup:true):
// the finished screen offers it once, quietly.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {backupHoldsSetup} from './RecoveryBackup';
vi.mock('../console/ChainIcon',async o=>({...await o<typeof import('../console/ChainIcon')>()}));

let view:ReactTestRenderer;
afterEach(async()=>{await act(async()=>view?.unmount());});

it('an unsaved backup holds setup only while Orbit says it blocks',()=>{
 expect(backupHoldsSetup(null)).toBe(true);
 expect(backupHoldsSetup({required:true,saved_by_user:false})).toBe(true);
 expect(backupHoldsSetup({required:true,saved_by_user:false,blocks_setup:true})).toBe(true);
 expect(backupHoldsSetup({required:true,saved_by_user:false,blocks_setup:false})).toBe(false);
 expect(backupHoldsSetup({required:true,saved_by_user:true})).toBe(false);
 expect(backupHoldsSetup({required:false,saved_by_user:false})).toBe(false);
});

it('the finished screen offers an unsaved backup once, quietly',async()=>{
 const {SetupCompletion}=await import('./SetupFunding');
 const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
 const onSaveBackup=vi.fn();
 await act(async()=>{view=create(<SetupCompletion scope={scope} prompt={null} navigate={()=>{}} onAddChain={()=>{}} backupOpen onSaveBackup={onSaveBackup}/>);});
 const text=JSON.stringify(view.toJSON());
 expect(text).toContain('Save your backup');
 expect(text).toContain('It’s the only way to recover your agent’s wallet and the gas money on it.');
 const save=view.root.findAllByType('button').find(b=>b.children.join('')==='Save backup')!;
 await act(async()=>{save.props.onClick();});
 expect(onSaveBackup).toHaveBeenCalledOnce();
});

it('shows no backup card when the backup is saved',async()=>{
 const {SetupCompletion}=await import('./SetupFunding');
 const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
 await act(async()=>{view=create(<SetupCompletion scope={scope} prompt={null} navigate={()=>{}} onAddChain={()=>{}}/>);});
 expect(JSON.stringify(view.toJSON())).not.toContain('Save your backup');
});
