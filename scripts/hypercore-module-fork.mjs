// Explicit local-only proof/caller acceptance for the reviewed candidate packet.
import fs from 'node:fs';
import { createRequire } from 'node:module';
const require = createRequire(new URL('../src/owner/web/package.json', import.meta.url));
const { encodeFunctionData, decodeFunctionResult, parseAbi, toFunctionSelector } = require('viem');
const rpcUrl = 'http://127.0.0.1:18549';
const packet = JSON.parse(fs.readFileSync(process.argv[2]));
const output = process.argv[3];
if (!output || fs.existsSync(output)) throw Error('New evidence path required');
// The Safe and module under test are supplied by the
// operator running the acceptance; they are not recorded in the repository.
const need = (name) => {
  const v = process.env[name];
  if (!/^0x[0-9a-fA-F]{40}$/.test(v ?? '')) throw Error(`${name} must be set to the address under test`);
  return v;
};
const safe = need('HYPERCORE_SAFE');
const module = need('HYPERCORE_MODULE');
const usdc = '0xb88339cb7199b77e23db6e890353e22632ba630f';
const wallet = '0x6b9e773128f453f5c2c60935ee2de2cbc5390a24';
const operator = '0x000000000000000000000000000000000000a111';
const testMinter = '0x000000000000000000000000000000000000a112';
if (packet.safe.toLowerCase() !== safe.toLowerCase() || packet.module.toLowerCase() !== module.toLowerCase() || packet.amount !== '10000000' || packet.value !== '0') throw Error('Reviewed packet scope mismatch');
let id = 0;
async function rpc(method, params = []) {
  const r = await (await fetch(rpcUrl, {method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({jsonrpc:'2.0',id:++id,method,params}),signal:AbortSignal.timeout(30000)})).json();
  if (r.error) { const e = Error(`${method}: ${r.error.message}`); e.rpc = r.error; throw e; }
  return r.result;
}
if (!(await rpc('web3_clientVersion')).toLowerCase().includes('anvil') || Number(await rpc('eth_chainId')) !== 999 || Number(await rpc('eth_blockNumber')) !== 45294650) throw Error('Fresh expected local HyperEVM fork required');
const abi = parseAbi([
  'function isModuleEnabled(address) view returns (bool)', 'function isOperator(address) view returns (bool)',
  'function allowedInstrRoot() view returns (bytes32)', 'function setAllowedInstrRoot(bytes32)', 'function addOperator(address)',
  'function masterMinter() view returns (address)', 'function configureMinter(address,uint256) returns (bool)',
  'function removeMinter(address) returns (bool)', 'function mint(address,uint256) returns (bool)',
  'function balanceOf(address) view returns (uint256)', 'function allowance(address,address) view returns (uint256)',
]);
const data = (functionName, args=[]) => encodeFunctionData({abi,functionName,args});
async function read(to, functionName, args=[]) { return decodeFunctionResult({abi,functionName,data:await rpc('eth_call',[{to,data:data(functionName,args)},'latest'])}); }
if (!await read(safe,'isModuleEnabled',[module])) throw Error('Expected enabled module');
const originalRoot = await read(module,'allowedInstrRoot');
const impersonated = new Set();
async function tx(from,to,calldata) {
  await rpc('anvil_impersonateAccount',[from]); impersonated.add(from);
  await rpc('anvil_setBalance',[from,'0x8ac7230489e80000']);
  const call = {from,to,data:calldata};
  const estimate = BigInt(await rpc('eth_estimateGas',[call]));
  const hash = await rpc('eth_sendTransaction',[{...call,gas:'0x'+(estimate*12n/10n).toString(16)}]);
  const receipt = await rpc('eth_getTransactionReceipt',[hash]);
  if (receipt?.status !== '0x1') throw Error(`Local transaction failed ${hash}`);
  return receipt;
}
async function refusal(from, calldata) {
  try { await rpc('eth_call',[{from,to:module,data:calldata},'latest']); }
  catch (e) {
    if (!e.rpc || !String(e.rpc.message).toLowerCase().includes('revert')) throw e;
    return e.rpc;
  }
  throw Error('Expected an EVM refusal');
}
try {
  await tx(safe,module,data('setAllowedInstrRoot',[packet.root]));
  await tx(safe,module,data('addOperator',[operator]));
  if (await read(module,'allowedInstrRoot') !== packet.root || !await read(module,'isOperator',[operator])) throw Error('Local authorization setup did not hold');
  const minter = await read(usdc,'masterMinter');
  await tx(minter,usdc,data('configureMinter',[testMinter,100000000n]));
  await tx(testMinter,usdc,data('mint',[safe,100000000n]));
  await tx(minter,usdc,data('removeMinter',[testMinter]));
  const before = await read(usdc,'balanceOf',[safe]);
  const badProof = await refusal(operator,packet.invalid_proof_calldata);
  if (!JSON.stringify(badProof).toLowerCase().includes(toFunctionSelector('InvalidInstructionProof()').slice(2).toLowerCase())) throw Error('Bad proof did not fail at the Merkle check');
  const badCaller = await refusal(testMinter,packet.calldata);
  await rpc('eth_call',[{from:operator,to:module,data:packet.calldata},'latest']);
  const receipt = await tx(operator,module,packet.calldata);
  const after = await read(usdc,'balanceOf',[safe]);
  const allowance = await read(usdc,'allowance',[safe,wallet]);
  if (before-after !== 10000000n || allowance !== 0n) throw Error('Incorrect Safe debit or remaining allowance');
  const evidence = {test_only:true,chain_id:999,fork_block:45294650,safe,module,operator,root:packet.root,original_root:originalRoot,consumer_wrapper:packet.consumer_wrapper,has_real_accounting:packet.has_real_accounting,invalid_proof:badProof,unauthorized_caller:badCaller,transaction:receipt.transactionHash,block:receipt.blockNumber,safe_debit:(before-after).toString(),allowance:allowance.toString(),logs:receipt.logs,hypercore_credit_verified:false,production_transactions:false,local_fixture_mutations:['Safe-only root setter','Safe-only addOperator','USDC masterMinter authorization, mint and removal'],limits:['No HyperCore trade/credit outcome','No production owner signatures','No NAV accounting or mandate policy test']};
  fs.writeFileSync(output,JSON.stringify(evidence,null,2));
  console.log(JSON.stringify({...evidence,logs:undefined},null,2));
} finally {
  for (const address of impersonated) await rpc('anvil_stopImpersonatingAccount',[address]);
}
