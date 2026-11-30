// Disposable Anvil fixture setup and execution. Never accepts a remote write RPC.
// Usage: node scripts/gas-top-up-fork.mjs setup|execute <fixture.json> [packets.json]
import fs from 'node:fs';
import {createRequire} from 'node:module';
const require = createRequire(new URL('../src/owner/web/package.json', import.meta.url));
const {encodeFunctionData, decodeFunctionResult, parseAbi, encodeAbiParameters, concatHex, toHex, keccak256, toFunctionSelector} = require('viem');
const [mode, file, packetsFile] = process.argv.slice(2);
const f = JSON.parse(fs.readFileSync(file));
const url = new URL(f.rpc);
if (url.hostname !== '127.0.0.1' || !f.test_only) throw Error('Disposable loopback fixture required');
let id = 0;
async function rpc(method, params=[]) {
  const response = await fetch(url, {method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify({jsonrpc:'2.0',id:++id,method,params}),signal:AbortSignal.timeout(30000)});
  const r = await response.json();
  if (r.error) { const e = Error(`${method}: ${r.error.message}`); e.rpc = r.error; throw e; }
  return r.result;
}
if (!(await rpc('web3_clientVersion')).toLowerCase().includes('anvil') || Number(await rpc('eth_chainId')) !== f.chain_id) throw Error('Expected matching Anvil chain');
const zero = '0x'+'00'.repeat(20), rootZero = '0x'+'00'.repeat(32);
const abi = parseAbi([
  'function wrapper() view returns (address)', 'function decimals() view returns (uint8)',
  'function balanceOf(address) view returns (uint256)', 'function allowance(address,address) view returns (uint256)',
  'function deposit() payable', 'function transfer(address,uint256) returns (bool)',
  'function setup(address[],uint256,address,bytes,address,address,uint256,address)',
  'function createProxyWithNonce(address,bytes,uint256) returns (address)',
  'function createModuleFree((address safe,uint8 initialOperatingMode,bytes32 initialAllowedInstrRoot,uint256 initialMaxPositionIncreaseLossBps,uint256 initialMaxPositionDecreaseLossBps,uint256 initialInstrCooldownDuration,uint256 initialMaxSwapLossBps,uint256 initialSwapCooldownDuration),bytes32,bytes32) returns (address)',
  'function initialize((address safe,uint8 initialOperatingMode,bytes32 initialAllowedInstrRoot,uint256 initialMaxPositionIncreaseLossBps,uint256 initialMaxPositionDecreaseLossBps,uint256 initialInstrCooldownDuration,uint256 initialMaxSwapLossBps,uint256 initialSwapCooldownDuration),(address initialProvider,uint256 initialSwapFeeRate))',
  'function moduleImplementation() view returns (address)', 'function registry() view returns (address)',
  'function enableModule(address)', 'function isModuleEnabled(address) view returns (bool)',
  'function setAllowedInstrRoot(bytes32)', 'function allowedInstrRoot() view returns (bytes32)',
  'function addOperator(address)', 'function isOperator(address) view returns (bool)',
]);
const data = (functionName,args=[]) => encodeFunctionData({abi,functionName,args});
async function read(to,functionName,args=[]) { return decodeFunctionResult({abi,functionName,data:await rpc('eth_call',[{to,data:data(functionName,args)},'latest'])}); }
async function tx(from,to,input,value=0n) {
  await rpc('anvil_impersonateAccount',[from]);
  const call={from,...(to ? {to}:{}),data:input,value:toHex(value)};
  const gas = BigInt(await rpc('eth_estimateGas',[call]));
  const hash = await rpc('eth_sendTransaction',[{...call,gas:toHex(gas*12n/10n)}]);
  const receipt = await rpc('eth_getTransactionReceipt',[hash]);
  if (receipt?.status !== '0x1') throw Error(`Failed local tx ${hash}`);
  await rpc('anvil_stopImpersonatingAccount',[from]);
  return receipt;
}
if (mode === 'setup') {
  if (f.forwarder) throw Error('Fixture already set up');
  f.fork_block = Number(await rpc('eth_blockNumber'));
  f.owner = (await rpc('eth_accounts'))[0];
  f.operator = '0x000000000000000000000000000000000000a111';
  f.guardian = '0x000000000000000000000000000000000000a112';
  f.outsider = '0x000000000000000000000000000000000000a113';
  for (const a of [f.owner,f.operator,f.guardian,f.outsider]) await rpc('anvil_setBalance',[a,toHex(10n**20n)]);
  if (await rpc('eth_getCode',[f.wrapper,'latest']) === '0x' || Number(await read(f.wrapper,'decimals')) !== 18) throw Error('Measured 18-decimal wrapped native required');
  const artifact = JSON.parse(fs.readFileSync(f.forwarder_artifact));
  const init = concatHex(['0x'+artifact.evm.bytecode.object,encodeAbiParameters([{type:'address'}],[f.wrapper])]);
  f.forwarder = f.deployed_forwarder || (await tx(f.owner,null,init)).contractAddress;
  if ((await read(f.forwarder,'wrapper')).toLowerCase() !== f.wrapper.toLowerCase()) throw Error('Forwarder wrapper mismatch');
  f.forwarder_code_hash = keccak256(await rpc('eth_getCode',[f.forwarder,'latest']));
  if (f.expected_forwarder_code_hash && f.forwarder_code_hash !== f.expected_forwarder_code_hash) throw Error('Forwarder code hash differs from measured deployment');
  f.forwarder_scope = f.deployed_forwarder ? 'existing deployment measured on the fork' : 'locally deployed original contract; not production deployment evidence';
  if (!f.safe) {
    const initializer=data('setup',[[f.owner],1n,zero,'0x','0xfd0732Dc9E303f09fCEf3a7388Ad10A83459Ec99',zero,0n,zero]);
    const factory='0x4e1DCf7AD4e460CfD30791CCC4F9c8a4f820ec67';
    const create=data('createProxyWithNonce',['0x29fcB43b46531BcA003ddC8FCB67FFE91900C762',initializer,9082026n]);
    f.safe=decodeFunctionResult({abi,functionName:'createProxyWithNonce',data:await rpc('eth_call',[{from:f.owner,to:factory,data:create},'latest'])});
    await tx(f.owner,factory,create);
    await rpc('anvil_setBalance',[f.safe,toHex(10n**19n)]);
    const params={safe:f.safe,initialOperatingMode:0,initialAllowedInstrRoot:rootZero,initialMaxPositionIncreaseLossBps:100n,initialMaxPositionDecreaseLossBps:100n,initialInstrCooldownDuration:0n,initialMaxSwapLossBps:100n,initialSwapCooldownDuration:0n};
    const moduleFactory='0x6d4131Ca2c0417D29760D2e860dE62D432C3F5eB';
    if (f.local_module_clone) {
      // Explicit test fixture when the production factory is permission-gated.
      // No factory setting, permission, implementation or storage is altered.
      const registry=await read(moduleFactory,'registry');
      const implementation=await read(registry,'moduleImplementation');
      if (await rpc('eth_getCode',[implementation,'latest']) === '0x') throw Error('No deployed module implementation');
      f.module_implementation=implementation;
      const clone=concatHex(['0x3d602d80600a3d3981f3363d3d373d3d3d363d73',implementation,'0x5af43d82803e903d91602b57fd5bf3']);
      f.module=(await tx(f.owner,null,clone)).contractAddress;
      await tx(f.owner,f.module,data('initialize',[params,{initialProvider:f.owner,initialSwapFeeRate:0n}]));
      f.module_scope='disposable EIP1167 clone of measured live implementation; production factory onboarding remains blocked';
    } else {
      const createModule=data('createModuleFree',[params,rootZero,rootZero]);
      f.module=decodeFunctionResult({abi,functionName:'createModuleFree',data:await rpc('eth_call',[{from:f.safe,to:moduleFactory,data:createModule},'latest'])});
      await tx(f.safe,moduleFactory,createModule);
    }
    await tx(f.safe,f.safe,data('enableModule',[f.module]));
  }
  if (!await read(f.safe,'isModuleEnabled',[f.module])) throw Error('Real Safe must enable real module');
  await rpc('anvil_setBalance',[f.safe,toHex(10n**19n)]);
  if (!await read(f.module,'isOperator',[f.operator])) await tx(f.safe,f.module,data('addOperator',[f.operator]));
  // Only fixture preparation deposits native and transfers the wrapped token.
  await tx(f.owner,f.wrapper,data('deposit'),10n**18n);
  await tx(f.owner,f.wrapper,data('transfer',[f.safe,10n**18n]));
  f.operator_amount='100000000000000'; f.guardian_amount='200000000000000';
  f.amount_scope='disposable fixture base units only; not production defaults';
  f.fixture_setup='Anvil balances/impersonation; local forwarder; real wrapped deposit+transfer; Safe/module root configured locally';
  fs.writeFileSync(file,JSON.stringify(f,null,2));
  console.log(JSON.stringify({chain:f.chain_id,safe:f.safe,module:f.module,forwarder:f.forwarder,wrapper:f.wrapper}));
} else if (mode === 'execute') {
  const packets=JSON.parse(fs.readFileSync(packetsFile));
  const evidence={test_only:true,production_transactions:false,fixture:f,results:[]};
  let oldPacket;
  for (const p of packets) {
    if (p.chain_id!==f.chain_id || p.safe.toLowerCase()!==f.safe.toLowerCase()) throw Error('Packet fixture mismatch');
    await tx(f.safe,f.module,data('setAllowedInstrRoot',[p.root]));
    if (await read(f.module,'allowedInstrRoot') !== p.root) throw Error('Root not installed');
    if (oldPacket) {
      let rejected;
      try { await rpc('eth_call',[{from:f.operator,to:f.module,data:oldPacket.actions[0].calldata},'latest']); } catch(e) { rejected=e.rpc; }
      if (!JSON.stringify(rejected)?.toLowerCase().includes(toFunctionSelector('InvalidInstructionProof()').slice(2).toLowerCase())) throw Error('Old composition proof not rejected after root change');
      evidence.old_proof_rejected_after_root_change=true;
    }
    for (const [index,a] of [...p.actions,...p.actions].entries()) {
      for (const [name,calldata] of Object.entries(a.tampered)) {
        let rejection;
        try { await rpc('eth_call',[{from:f.operator,to:f.module,data:calldata},'latest']); }
        catch(e) { rejection=e.rpc; }
        if (!JSON.stringify(rejection)?.toLowerCase().includes(toFunctionSelector('InvalidInstructionProof()').slice(2).toLowerCase())) throw Error(`${name}: expected Merkle-proof rejection`);
      }
      let unauthorized;
      try { await rpc('eth_call',[{from:f.outsider,to:f.module,data:a.calldata},'latest']); } catch(e) { unauthorized=e.rpc; }
      if (!unauthorized?.message?.toLowerCase().includes('revert')) throw Error('Unauthorized caller not rejected');
      const recipient=a.recipient;
      const before=BigInt(await rpc('eth_getBalance',[recipient,'latest']));
      const wrappedBefore=await read(f.wrapper,'balanceOf',[f.safe]);
      const receipt=await tx(f.operator,f.module,a.calldata);
      const after=BigInt(await rpc('eth_getBalance',[recipient,'latest']));
      const fee=recipient.toLowerCase()===f.operator.toLowerCase()?BigInt(receipt.gasUsed)*BigInt(receipt.effectiveGasPrice):0n;
      const credit=after-before+fee;
      const debit=wrappedBefore-await read(f.wrapper,'balanceOf',[f.safe]);
      if (credit!==BigInt(a.amount)||debit!==credit||await read(f.wrapper,'allowance',[f.safe,f.forwarder])!==0n) throw Error('Native delta/wrapped debit/allowance mismatch');
      evidence.results.push({composition:p.name,repeat:index>=p.actions.length,action:a.name,native_credit:credit.toString(),wrapped_debit:debit.toString(),gas_used:receipt.gasUsed,transaction:receipt.transactionHash,tampering_rejected:Object.keys(a.tampered),unauthorized_caller_rejected:true,outer_value:'0',remaining_allowance:'0'});
    }
    oldPacket=p;
  }
  fs.writeFileSync(file.replace(/\.json$/,'.execution.json'),JSON.stringify(evidence,null,2));
  console.log(JSON.stringify(evidence.results));
} else throw Error('Expected setup or execute');
