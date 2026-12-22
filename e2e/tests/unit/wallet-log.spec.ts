import { expect, test } from '@playwright/test';
import { askedToSign } from '../../src/wallet.js';

test.describe('what the wallet log says', () => {
  test('a 32-byte code and a readable text are told apart, without their content', () => {
    const code = `0x${'ab'.repeat(32)}`;
    const text = `0x${Buffer.from('Limits for your agent').toString('hex')}`;
    expect(askedToSign('personal_sign', [code, '0x0'])).toBe('signature of a 32-byte code');
    expect(askedToSign('personal_sign', [text, '0x0'])).toBe('signature of a readable text');
    expect(askedToSign('eth_sendTransaction', [{ to: '0x0', data: code }])).toBe('transaction');
  });

  test('reads and connecting are not signatures', () => {
    for (const m of ['eth_accounts', 'eth_requestAccounts', 'eth_call', 'wallet_switchEthereumChain']) expect(askedToSign(m, [])).toBeNull();
  });
});
