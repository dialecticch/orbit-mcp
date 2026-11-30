#!/usr/bin/env node
// Local billing fixture: exact quoted allowance through a real Safe transaction.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createRequire } from 'node:module';
const require = createRequire(new URL('../src/owner/web/package.json', import.meta.url));
const { parseAbi, encodeFunctionData, decodeFunctionResult, concatHex, padHex, toHex, keccak256, stringToHex } = require('viem');
const file = fs.realpathSync(process.argv[2]);
if (!file.startsWith(fs.realpathSync(os.tmpdir()) + path.sep) || path.basename(file) !== 'session.json') throw Error('Disposable harness session required');
const session = JSON.parse(fs.readFileSync(file));
if (!session.local_billing || session.chain_id !== 8453 || new URL(session.rpc).hostname !== '127.0.0.1') throw Error('Explicit local billing mode required');
const confirmation = JSON.parse(fs.readFileSync(path.join(session.state, 'state/onboarding-subscribe.json')));
if (!confirmation.confirmed || !['basic', 'pro'].includes(confirmation.tier)) throw Error('Review and confirm the quote in the browser first');
const page = new URL(session.url);
const response = await fetch(page.origin + '/api/console/present_subscription_quote', { method: 'POST', headers: { 'Content-Type': 'application/json', Authorization: 'Bearer ' + page.searchParams.get('token') }, body: JSON.stringify({ safe: 'base-safe', tier: confirmation.tier }) });
if (!response.ok) throw Error('Quote unavailable');
const quote = await response.json();
const terms = quote.packages?.[0];
if (quote.packages?.length !== 1 || quote.payment_network?.chain_id !== 8453 || terms.tier !== confirmation.tier || terms.source !== 'signed_catalog' || terms.token.toLowerCase() !== '0x833589fcd6edb6e08f4c7c32d4f71b54bda02913' || BigInt(terms.price_raw) <= 0n || BigInt(terms.price_raw) > 1000000n) throw Error('One bounded signed local USDC quote required');
let id = 0;
async function rpc(method, params = []) {
  const r = await (await fetch(session.rpc, {method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({jsonrpc:'2.0',id:++id,method,params})})).json();
  if (r.error) throw Error(JSON.stringify(r.error));
  return r.result;
}
if (!(await rpc('web3_clientVersion')).toLowerCase().includes('anvil') || Number(await rpc('eth_chainId')) !== 8453) throw Error('Local Base Anvil required');
const safe = JSON.parse(fs.readFileSync(path.join(session.state,'state/quick-setup/base/safe_deployed.json'))).actual;
if (safe.toLowerCase() !== quote.safe_address.toLowerCase()) throw Error('Quote Safe mismatch');
const owner = '0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266';
const abi = parseAbi(['function getOwners() view returns (address[])','function getThreshold() view returns (uint256)','function nonce() view returns (uint256)','function execTransaction(address to,uint256 value,bytes data,uint8 operation,uint256 safeTxGas,uint256 baseGas,uint256 gasPrice,address gasToken,address refundReceiver,bytes signatures) returns (bool)']);
async function read(functionName) { return decodeFunctionResult({abi,functionName,data:await rpc('eth_call',[{to:safe,data:encodeFunctionData({abi,functionName})},'latest'])}); }
const owners = await read('getOwners');
if (owners.length !== 1 || owners[0].toLowerCase() !== owner.toLowerCase() || await read('getThreshold') !== 1n) throw Error('Only disposable Anvil owner allowed');
const erc20 = parseAbi(['function allowance(address owner,address spender) view returns (uint256)','function approve(address spender,uint256 amount) returns (bool)']);
async function allowance() { return decodeFunctionResult({abi:erc20,functionName:'allowance',data:await rpc('eth_call',[{to:terms.token,data:encodeFunctionData({abi:erc20,functionName:'allowance',args:[safe,terms.spender]})},'latest'])}); }
const before = await allowance();
if (before === BigInt(terms.price_raw)) { console.log('Exact allowance already exists; no duplicate approval'); process.exit(0); }
if (before !== 0n) throw Error('A different allowance exists; reconcile it first');
const zero = '0x0000000000000000000000000000000000000000';
const signature = concatHex([padHex(owner,{size:32}),padHex('0x00',{size:32}),'0x01']);
const approval = encodeFunctionData({abi:erc20,functionName:'approve',args:[terms.spender,BigInt(terms.price_raw)]});
const call = {from:owner,to:safe,data:encodeFunctionData({abi,functionName:'execTransaction',args:[terms.token,0n,approval,0,0n,0n,0n,zero,zero,signature]})};
if (!decodeFunctionResult({abi,functionName:'execTransaction',data:await rpc('eth_call',[call,'latest'])})) throw Error('Safe simulation failed');
call.gas = toHex(BigInt(await rpc('eth_estimateGas',[call])) * 12n / 10n);
const nonce = await read('nonce');
const hash = await rpc('eth_sendTransaction',[call]);
const receipt = await rpc('eth_getTransactionReceipt',[hash]);
if (receipt?.status !== '0x1' || !receipt.logs.some(l => l.address.toLowerCase() === safe.toLowerCase() && l.topics[0] === keccak256(stringToHex('ExecutionSuccess(bytes32,uint256)'))) || await read('nonce') !== nonce + 1n || await allowance() !== BigInt(terms.price_raw)) throw Error('Approval not verified: ' + hash);
const evidence = {test_only:true,wallet_integration_tested:false,method:'Safe execTransaction with unlocked Anvil owner',safe,tier:terms.tier,amount:terms.price_raw,token:terms.token,spender:terms.spender,transaction:hash,block:Number(receipt.blockNumber),nonce:String(nonce),quote};
fs.writeFileSync(path.join(session.state,`subscription-approval-${terms.tier}-${nonce}.json`),JSON.stringify(evidence,null,2),{mode:0o600});
console.log(JSON.stringify({...evidence,quote:undefined},null,2));
