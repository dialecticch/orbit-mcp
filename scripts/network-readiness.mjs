// Read-only infrastructure audit. Candidate address equality is not evidence:
// chain ID, code, registry and permissionless flag are checked independently.
import fs from 'node:fs';
import { createRequire } from 'node:module';
const require = createRequire(new URL('../src/owner/web/package.json', import.meta.url));
const { toFunctionSelector, keccak256 } = require('viem');
const networks = [
  ['mainnet', 1, 'https://ethereum-rpc.publicnode.com', 'ETH'],
  ['base', 8453, 'https://base-rpc.publicnode.com', 'ETH'],
  ['optimism', 10, 'https://mainnet.optimism.io', 'ETH'],
  ['hyperevm', 999, 'https://rpc.hyperliquid.xyz/evm', 'HYPE'],
  ['robinhood', 4663, 'https://rpc.mainnet.chain.robinhood.com', 'ETH'],
];
const candidates = {
  safe_factory: '0x4e1DCf7AD4e460CfD30791CCC4F9c8a4f820ec67',
  safe_singleton: '0x29fcB43b46531BcA003ddC8FCB67FFE91900C762',
  safe_fallback: '0xfd0732Dc9E303f09fCEf3a7388Ad10A83459Ec99',
  module_factory: '0x6d4131Ca2c0417D29760D2e860dE62D432C3F5eB',
};
let id = 0;
const report = [];
for (const [chain, chainId, endpoint, nativeSymbol] of networks) {
  const row = { chain, chainId, nativeSymbol, read_only: true, contracts: {} };
  async function rpc(method, params = []) {
    const response = await fetch(endpoint, { method: 'POST', signal: AbortSignal.timeout(15000), headers: {'Content-Type':'application/json'}, body: JSON.stringify({jsonrpc:'2.0', id:++id, method, params}) });
    if (!response.ok) throw Error(`HTTP ${response.status}`);
    const body = await response.json();
    if (body.error) throw Error(`${method}: ${body.error.message}`);
    return body.result;
  }
  async function read(to, signature) { return rpc('eth_call', [{to, data:toFunctionSelector(signature)}, row.block]); }
  async function code(address) {
    const bytes = await rpc('eth_getCode', [address, row.block]);
    return {address, code_bytes:(bytes.length-2)/2, code_hash:keccak256(bytes)};
  }
  try {
    if (Number(await rpc('eth_chainId')) !== chainId) throw Error('chain ID mismatch');
    row.block = await rpc('eth_blockNumber');
    for (const [name, address] of Object.entries(candidates)) row.contracts[name] = await code(address);
    if (row.contracts.module_factory.code_bytes) {
      row.free_deployment = BigInt(await read(candidates.module_factory, 'freeDeployment()')) !== 0n;
      const registry = '0x' + (await read(candidates.module_factory, 'registry()')).slice(-40);
      row.contracts.registry = await code(registry);
      const implementation = '0x' + (await read(registry, 'moduleImplementation()')).slice(-40);
      row.contracts.module_implementation = await code(implementation);
    }
    row.new_safe_prerequisites_present = Object.values(row.contracts).every(c => c.code_bytes > 0) && row.free_deployment === true;
    row.actual_safe_deployment_tested = false;
  } catch (error) { row.error = error.message; }
  report.push(row);
}
const result = { checked_at: new Date().toISOString(), networks:report, limits:['No deployment or signing', 'No owner authorization or package readiness assertion', 'No HyperCore execution assertion'] };
if (process.argv[2]) fs.writeFileSync(process.argv[2], JSON.stringify(result, null, 2));
console.log(JSON.stringify(result, null, 2));
