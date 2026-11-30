import {readdirSync,readFileSync} from 'node:fs';
import {join,relative} from 'node:path';
import {fileURLToPath} from 'node:url';
import {renderToStaticMarkup} from 'react-dom/server';
import {describe,expect,it} from 'vitest';
import {chainName} from './console/ChainIcon';
import {fundingChainName} from './wizard/FundingDestination';
import {RpcEditor} from './console/SettingsPanel';
import {setupCallLabel} from './wizard/SetupEffects';

// A person sees a network's name ("Base"), never its config key
// ("base"), its chain id ("8453") or its environment ("production").
// Every label goes through chainName().

const root=fileURLToPath(new URL('.',import.meta.url));
function sources(dir=root,out:string[]=[]):string[]{
 for(const entry of readdirSync(dir,{withFileTypes:true})){
  const file=join(dir,entry.name);
  if(entry.isDirectory())sources(file,out);
  else if(/\.tsx?$/.test(file)&&!/\.test\./.test(file)&&!/preview\.tsx$/.test(file))out.push(file);
 }
 return out;
}
// Rendered text only: a JSX child `{x.chain}` / `{chains}` / `{x.chain_id}`,
// or a template piece `${x.chain}` inside visible text. Props (`chain={…}`),
// keys, ids, URLs and storage keys pass values, not labels.
const RAW_CHILD=/(?<![=$(,:?]\s*)\{\s*[\w.?!]*?\b(?:chain|chains|dest_chain|chain_id|chainId|destination_chain_id)\s*\}/g;
const RAW_TEMPLATE=/\$\{\s*[\w.?!]*?\b(?:chain|dest_chain|chain_id|chainId|destination_chain_id|expected_chain_id)\s*\}/g;
// A literal "Chain ${…}" / "chain ${…}" puts a number
// on screen whatever the variable is called (a bare `${id}` included).
const LITERAL_CHAIN=/\b[Cc]hain \$\{/g;
// A private name map drifts from the shared one: there is one, chainName in
// console/ChainIcon.tsx.
const PRIVATE_MAP=/const\s+chainName\s*=|chains\s*(?::\s*Record<string,\s*string>)?\s*=\s*\{[^}]*'8453'/;
const NOT_A_LABEL=/(key=|id=\{|getItem|setItem|encodeURIComponent|\/api\/|Key\(|:\$\{|\$\{[^}]*\}:)/;

describe('network names on screen',()=>{
 it('never renders a raw chain key, id or environment as a label',()=>{
  const offenders:string[]=[];
  for(const file of sources()){
   readFileSync(file,'utf8').split('\n').forEach((line,i)=>{
    // Text copied for the agent may name a chain id; it is not a label.
    const code=/clipboard/.test(line)?'':line.replace(/\/\/.*$/,'');
    for(const m of code.matchAll(RAW_CHILD))offenders.push(`${relative(root,file)}:${i+1} ${m[0]}`);
    for(const m of code.matchAll(RAW_TEMPLATE)){
     const around=code.slice(Math.max(0,m.index!-40),m.index!+m[0].length+10);
     if(!NOT_A_LABEL.test(around))offenders.push(`${relative(root,file)}:${i+1} ${m[0]}`);
    }
    if(/·\s*\{[\w.?!]*environment\}/.test(code))offenders.push(`${relative(root,file)}:${i+1} environment`);
    for(const m of code.matchAll(LITERAL_CHAIN))offenders.push(`${relative(root,file)}:${i+1} ${m[0]}`);
    if(!file.endsWith('ChainIcon.tsx')&&PRIVATE_MAP.test(code))offenders.push(`${relative(root,file)}:${i+1} private chain name map`);
    if(/>\s*Destination chain ID\b|aria-label="Destination chain ID"/.test(code))offenders.push(`${relative(root,file)}:${i+1} chain id input`);
   });
  }
  expect(offenders).toEqual([]);
 });

 it('has one name per network, including where funds are sent',()=>{
  expect(chainName('base')).toBe('Base');
  expect(chainName('mainnet')).toBe('Ethereum');
  // Every network Orbit supports, by key and by id.
  for(const [key,id,name] of [['base','8453','Base'],['mainnet','1','Ethereum'],['optimism','10','Optimism'],['hyperevm','999','HyperEVM'],['robinhood','4663','Robinhood']]){expect(chainName(key)).toBe(name);expect(chainName(id)).toBe(name);expect(chainName(Number(id))).toBe(name);}
  expect(fundingChainName('base')).toBe(chainName('base'));
  expect(fundingChainName('mainnet')).toBe(chainName('mainnet'));
 });

 it('names the network in network settings, without its id',()=>{
  const html=renderToStaticMarkup(<RpcEditor row={{chain:'base',chain_id:8453,editable:true,saved_endpoints:[],active_endpoints:[],activation_pending:false} as never} revision="r" onSaved={()=>{}}/>);
  expect(html).toContain('<strong>Base</strong>');
  expect(html).not.toContain('8453');
  expect(html).not.toMatch(/>base\b/);
 });
 it('names bridge recipients on the first-run setup review for every network',()=>{
  for(const [id,name] of [['10','Optimism'],['4663','Robinhood'],['8453','Base']])
   expect(setupCallLabel({to:'0x'+'3'.repeat(40),sig:'addRecipient(uint256,address)',args:[id,'0x'+'2'.repeat(40)],summary:''},{safe:'0x'+'1'.repeat(40),module:'0x'+'3'.repeat(40)}).label).toBe(`Bridge recipient · ${name}`);
 });
});
