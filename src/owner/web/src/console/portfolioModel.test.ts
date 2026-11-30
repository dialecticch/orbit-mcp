import { describe, expect, it } from 'vitest';
import { decimal, portfolioModel } from './portfolioModel';
import { approvedPortfolio } from './__fixtures__/portfolio';

// A fleet entry's nav.amount may include Hyperliquid; the page reconciles each Safe's EVM rows against nav.evm_amount and adds
// Core itself, so Core is never counted twice.
describe('per-Safe headline with Hyperliquid', () => {
  it('reconciles EVM rows against nav.evm_amount when the headline includes Core', () => {
    const d = structuredClone(approvedPortfolio) as typeof approvedPortfolio & { nav: { evm_amount?: string } };
    d.nav.evm_amount = d.nav.amount;
    d.nav.amount = '99.99';
    const m = portfolioModel(d);
    expect(m.nav).toBe(decimal('77.24'));
    expect(m.positionReason).toBeNull();
  });
  it('still reads nav.amount from an answer without nav.evm_amount', () => {
    expect(portfolioModel(structuredClone(approvedPortfolio)).nav).toBe(decimal('77.24'));
  });
});
