#!/usr/bin/env node
// Execute a verified test batch with Anvil's unlocked owner through the real Safe.
import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import { createRequire } from 'node:module';
const require = createRequire(new URL('../src/owner/web/package.json', import.meta.url));
const { encodeFunctionData, parseAbi, decodeFunctionResult, concatHex, padHex, toHex, keccak256, stringToHex } = require('viem');
const sessionPath = fs.realpathSync(process.argv[2]);
if (!sessionPath.startsWith(fs.realpathSync(os.tmpdir()) + path.sep) || path.basename(sessionPath) !== 'session.json') throw Error('Disposable session required');
const session = JSON.parse(fs.readFileSync(sessionPath));
const supportedChains = { base: 8453, mainnet: 1, hyperevm: 999 };
if (new URL(session.rpc).hostname !== '127.0.0.1' || supportedChains[session.chain] !== session.chain_id) throw Error('Only isolated Base, Ethereum or HyperEVM Anvil sessions are supported');
const pendingOnly = process.argv[3] === '--pending-only';
const pendingPath = path.join(session.state, 'safe-batch-pending.json');
if (fs.existsSync(pendingPath)) throw Error('Pending execution already recorded; inspect or drop it before any explicit new test');
const evidencePath = path.join(session.state, 'safe-batch-execution.json');
if (fs.existsSync(evidencePath)) throw Error('Execution already recorded; refusing to replay');
let id = 0;
async function rpc(method, params = []) {
  const result = await (await fetch(session.rpc, { method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify({jsonrpc:'2.0',id:++id,method,params}) })).json();
  if (result.error) throw Error(JSON.stringify(result.error));
  return result.result;
}
if (!(await rpc('web3_clientVersion')).toLowerCase().includes('anvil') || Number(await rpc('eth_chainId')) !== session.chain_id) throw Error('Expected matching local Anvil fork');
const receipt = name => JSON.parse(fs.readFileSync(path.join(session.state, 'state/quick-setup', session.chain, name + '.json')));
const safe = receipt('safe_deployed').actual;
const module = receipt('module_deployed').actual;
const owner = '0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266';
const abi = parseAbi(['function getOwners() view returns (address[])', 'function getThreshold() view returns (uint256)', 'function nonce() view returns (uint256)', 'function execTransaction(address to,uint256 value,bytes data,uint8 operation,uint256 safeTxGas,uint256 baseGas,uint256 gasPrice,address gasToken,address refundReceiver,bytes signatures) returns (bool)']);
async function read(functionName) {
  const data = await rpc('eth_call', [{to:safe,data:encodeFunctionData({abi,functionName})},'latest']);
  return decodeFunctionResult({abi,functionName,data});
}
const owners = await read('getOwners');
if (owners.length !== 1 || owners[0].toLowerCase() !== owner.toLowerCase() || await read('getThreshold') !== 1n) throw Error('Safe must belong solely to the disposable Anvil owner');
const batch = JSON.parse(fs.readFileSync(path.join(session.state, 'batch-result.json')));
if (typeof batch.sim !== 'string' || !batch.sim.startsWith('verified:')) throw Error('Verified batch simulation required');
const transactions = batch.tx_builder_json.transactions;
if (!transactions?.length || transactions.some(t => BigInt(t.value || 0) !== 0n || ![safe.toLowerCase(),module.toLowerCase()].includes(t.to.toLowerCase()) || !/^0x[0-9a-f]*$/i.test(t.data))) throw Error('Only reviewed zero-value Safe/module configuration calls are permitted');
const packed = concatHex(transactions.map(t => concatHex(['0x00',t.to,padHex('0x00',{size:32}),padHex(toHex((t.data.length-2)/2),{size:32}),t.data])));
const multisend = '0x9641d764fc13c8B624c04430C7356C1C7C8102e2';
if (await rpc('eth_getCode',[multisend,'latest']) === '0x') throw Error('Safe MultiSendCallOnly is absent');
const data = encodeFunctionData({abi:parseAbi(['function multiSend(bytes transactions)']),functionName:'multiSend',args:[packed]});
const zero = '0x0000000000000000000000000000000000000000';
const signature = concatHex([padHex(owner,{size:32}),padHex('0x00',{size:32}),'0x01']);
const call = {from:owner,to:safe,data:encodeFunctionData({abi,functionName:'execTransaction',args:[multisend,0n,data,1,0n,0n,0n,zero,zero,signature]})};
const nonceBefore = await read('nonce');
const simulation = await rpc('eth_call',[call,'latest']);
if (!decodeFunctionResult({abi,functionName:'execTransaction',data:simulation})) throw Error('Actual Safe execution simulation failed');
call.gas = toHex(BigInt(await rpc('eth_estimateGas',[call])) * 12n / 10n);
if (pendingOnly) {
  // Negative owner authorization: a different account's prevalidated signature
  // cannot authorize this Safe. This is not a wallet-cancellation UI test.
  const unauthorized = '0x000000000000000000000000000000000000b222';
  const rejectedSignature = concatHex([padHex(unauthorized,{size:32}),padHex('0x00',{size:32}),'0x01']);
  const invalid = {...call,data:encodeFunctionData({abi,functionName:'execTransaction',args:[multisend,0n,data,1,0n,0n,0n,zero,zero,rejectedSignature]})};
  let rejection;
  try { await rpc('eth_call',[invalid,'latest']); } catch (e) { rejection=e.message; }
  if (!rejection) throw Error('Invalid owner signature unexpectedly accepted');
  await rpc('evm_setAutomine',[false]);
  try {
    const txHash = await rpc('eth_sendTransaction',[call]);
    if (await rpc('eth_getTransactionReceipt',[txHash])) throw Error('Pending transaction unexpectedly mined');
    const evidence={test_only:true,chain:session.chain,safe,module,owner,txHash,nonceBefore:String(nonceBefore),invalid_owner_signature_rejected:true,rejection,pending:true,automine_disabled:true,wallet_integration_tested:false};
    fs.writeFileSync(pendingPath,JSON.stringify(evidence,null,2),{mode:0o600});
    console.log(JSON.stringify(evidence,null,2));
  } catch (e) { await rpc('evm_setAutomine',[true]); throw e; }
  // The test driver must inspect/drop the tx and restore automining explicitly.
  process.exit(0);
}
const txHash = await rpc('eth_sendTransaction',[call]);
let mined;
for (let n=0;n<30;n++) {
  mined = await rpc('eth_getTransactionReceipt',[txHash]);
  if (mined) break;
  await new Promise(resolve=>setTimeout(resolve,500));
}
if (!mined || mined.status !== '0x1') throw Error('Transaction did not succeed: '+txHash);
const successTopic = keccak256(stringToHex('ExecutionSuccess(bytes32,uint256)'));
if (!mined.logs.some(l=>l.address.toLowerCase()===safe.toLowerCase() && l.topics[0]===successTopic)) throw Error('Missing Safe ExecutionSuccess: '+txHash);
const nonceAfter = await read('nonce');
if (nonceAfter !== nonceBefore + 1n) throw Error('Safe nonce did not advance once');
const evidence = {test_only:true,rpc:session.rpc,safe,owner,txHash,blockNumber:Number(mined.blockNumber),calls:transactions.length,nonceBefore:String(nonceBefore),nonceAfter:String(nonceAfter),installs_root:batch.installs_root,method:'Safe execTransaction, unlocked disposable Anvil owner with prevalidated signature',wallet_integration_tested:false};
fs.writeFileSync(evidencePath,JSON.stringify(evidence,null,2),{mode:0o600});
console.log(JSON.stringify(evidence,null,2));
