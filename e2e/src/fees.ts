import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { hexToString, parseEther, type Hex } from 'viem';
import { expect, type Page, type Response } from '@playwright/test';
import type { Chain, World } from './world.js';
import type { TestWallet } from './wallet.js';

/**
 * Adding a network: the fees the owner approves, and what is really paid. With a priced plan the page asks for one wallet
 * signature (“Confirm with your wallet”), which names the most that may go out; without one the owner sends the fees.
 */
export type Network = 'Ethereum' | 'HyperEVM';
const CHAIN: Record<Network, Chain> = { Ethereum: 'mainnet', HyperEVM: 'hyperevm' }, UNIT: Record<Network, string> = { Ethereum: 'ETH', HyperEVM: 'HYPE' };
const flat = (s: string) => s.replace(/\s+/g, ' ').trim();

export interface Shown { gas: bigint; guardian: bigint; fees: bigint[] }
/** The dialog's sentence, whole: this network, the agent's gas, the guardian and the fees, and nothing else. */
export function readFees(text: string, network: Network): Shown {
  const n = '(\\d+(?:\\.\\d{1,18})?)', u = UNIT[network];
  const m = new RegExp(`^${network}: gas moved to your agent up to ${n} ETH, guardian up to ${n} ${u}, fees up to ${n} ETH \\+ ${n} ${u}$`).exec(flat(text));
  if (!m) throw new Error(`Add a network → ${network}: the wallet is asked to confirm something else: “${flat(text)}”`);
  return { gas: parseEther(m[1]), guardian: parseEther(m[2]), fees: [parseEther(m[3]), parseEther(m[4])] };
}

interface At { nonce: number; block: number; agent: bigint; guardian: bigint }
interface Payment { value: bigint; fee: bigint; toGuardian: boolean }

export class NetworkFees {
  readonly notes: string[] = [];
  /** What the owner signed for, once they did. */
  shown: Shown | null = null;
  /** The plan went into one signature with the limits instead. */
  together = false;
  private before: { base: At; there: At } | null = null;
  /** The plan Orbit answered last has gas for exactly this network. */
  private pays = false;
  private told = false;
  private counted = false;
  private readonly answers: string[] = [];
  private readonly stopListening: () => void;
  private readonly chain: Chain;

  constructor(private readonly page: Page, private readonly world: World, private readonly wallet: TestWallet, readonly network: Network) {
    this.chain = CHAIN[network];
    // Orbit's answers about the plan while the network is chosen: why there is one, or none.
    const heard = (r: Response) => {
      if (!r.url().endsWith('/api/console/get_funding_plan')) return;
      void r.json().then((j: { data?: { code?: string }; networks?: { chain: string; lines?: { kind: string }[] }[] }) => {
        this.pays = r.ok() && !!j.networks?.some(n => n.chain === this.chain && n.lines?.some(l => l.kind === 'gas_route'));
        this.answers.push(!r.ok() ? String(j?.data?.code ?? r.status()) : this.pays ? 'priced' : `a plan without gas for ${this.network}`);
      }).catch(() => {});
    };
    page.on('response', heard);
    this.stopListening = () => page.off('response', heard);
  }

  /** The dialog every owner-confirmed action uses; here only the fees of this network may be signed in it. */
  dialog() { return this.page.getByRole('dialog', { name: 'Confirm with your wallet' }); }

  private key(name: 'operator' | 'guardian'): string {
    const a = JSON.parse(readFileSync(join(this.world.state, 'keystore', `${name}.json`), 'utf8')).address as string;
    return (a.startsWith('0x') ? a : `0x${a}`).toLowerCase();
  }

  private async at(chain: Chain): Promise<At> {
    const read = async (m: string, p: unknown[]) => BigInt(await this.world.rpc(chain, m, p));
    const [nonce, block, agent, guardian] = await Promise.all([read('eth_getTransactionCount', [this.key('operator'), 'latest']), read('eth_blockNumber', []),
      read('eth_getBalance', [this.key('operator'), 'latest']), read('eth_getBalance', [this.key('guardian'), 'latest'])]);
    return { nonce: Number(nonce), block: Number(block), agent, guardian };
  }

  /** The owner approved a plan that pays this network's gas: on its own, or in one signature with the limits. */
  get approved(): boolean { return !!this.shown || (this.together && this.pays); }

  /** The owner's own sends to the agent's wallet since the network was chosen: the gas, when no plan pays it. */
  private asked = 0;
  private ownerSends(): number {
    return this.wallet.calls.slice(this.asked).filter(c => c.method === 'eth_sendTransaction' && String((c.params[0] as { to?: string })?.to).toLowerCase() === this.key('operator')).length;
  }

  /** Before the owner's click: what has gone out so far. */
  async mark() { this.asked = this.wallet.calls.length; this.before = { base: await this.at('base'), there: await this.at(this.chain) }; }

  /** The one signature: exactly this network's fees, and nothing paid before it. */
  async sign() {
    if (this.shown) throw new Error(`Add a network → ${this.network}: the wallet is asked to confirm the fees a second time`);
    const dialog = this.dialog(), button = dialog.getByRole('button', { name: 'Sign with your wallet', exact: true });
    await expect(button).toBeEnabled({ timeout: 60_000 });
    const text = flat(await dialog.locator('.owner-sign-sentence').innerText()), shown = readFees(text, this.network);
    const now = { base: await this.at('base'), there: await this.at(this.chain) };
    for (const [where, a, b] of [['Base', this.before!.base, now.base], [this.network, this.before!.there, now.there]] as const) {
      expect([b.nonce, b.agent, b.guardian].join(' '), `nothing goes out on ${where} before the owner signs`).toBe([a.nonce, a.agent, a.guardian].join(' '));
    }
    const count = this.wallet.calls.length;
    await button.click();
    await expect(dialog).toBeHidden({ timeout: 120_000 });
    const signed = this.wallet.calls.slice(count).filter(c => /^(personal_sign|eth_sign|eth_signTypedData_v4|eth_sendTransaction)$/.test(c.method));
    expect(signed.map(c => c.method), 'one signature for the fees').toEqual(['personal_sign']);
    expect(flat(hexToString(signed[0].params[0] as Hex)), 'the wallet signs the text on screen').toContain(text);
    this.shown = shown;
    this.notes.push(`${this.network}: signed once: “${text}”`);
  }

  /** The network is chosen: which way the fees go, and why. */
  chosen() {
    this.stopListening();
    this.told = true;
    this.notes.push(`${this.network}: ${this.shown ? 'a priced plan pays the fees' : this.approved ? 'the plan was approved in one signature with the limits' : 'no plan was approved, the owner sends the fees'} (Orbit about the plan: ${this.answers.join(', ') || 'nothing'})`);
  }

  /** The agent's payments (a value was sent) on `chain` since the owner signed. */
  private async payments(chain: Chain): Promise<Payment[]> {
    const from = chain === 'base' ? this.before!.base : this.before!.there, agent = this.key('operator'), guardian = this.key('guardian');
    const found: Payment[] = [], end = Number(BigInt(await this.world.rpc(chain, 'eth_blockNumber')));
    for (let k = from.block + 1; k <= end; k++) {
      const block = await this.world.rpc(chain, 'eth_getBlockByNumber', [`0x${k.toString(16)}`, true]) as { transactions: { from: string; to: string | null; value: string; hash: string }[] };
      for (const t of block.transactions) {
        if (t.from.toLowerCase() !== agent || BigInt(t.value) === 0n) continue;
        const r = await this.world.rpc(chain, 'eth_getTransactionReceipt', [t.hash]) as { gasUsed: string; effectiveGasPrice: string; l1Fee?: string; status: string };
        found.push({ value: r.status === '0x1' ? BigInt(t.value) : 0n, fee: BigInt(r.gasUsed) * BigInt(r.effectiveGasPrice) + BigInt(r.l1Fee ?? '0x0'), toGuardian: t.to?.toLowerCase() === guardian });
      }
    }
    return found;
  }

  /** Under an approved plan: whether the agent's gas left its Base wallet, within `ms`. */
  async gasLeftBase(ms: number): Promise<boolean> {
    const left = async () => (await this.payments('base')).length > 0;
    for (const end = Date.now() + ms; Date.now() < end;) { if (await left()) return true; await new Promise(r => setTimeout(r, 3_000)); }
    return left();
  }

  /** Without a plan the page's own screen has to ask the owner for the gas. */
  ownerPaid(sent: boolean) {
    if (this.approved) return;
    expect(sent, `Add a network → ${this.network}: without an approved plan the page asks the owner to send the fees`).toBe(true);
  }

  /** What was paid, counted and noted. */
  private async count() {
    const sum = (p: Payment[]) => ({ value: p.reduce((s, x) => s + x.value, 0n), fee: p.reduce((s, x) => s + x.fee, 0n) });
    const base = await this.payments('base'), there = await this.payments(this.chain), moved = sum(base), guardian = sum(there.filter(p => p.toGuardian));
    const most = (n?: bigint) => n === undefined ? '' : ` of at most ${n}`;
    this.notes.push(`${this.network}: from the agent on Base ${base.length} payment(s), ${moved.value} wei${most(this.shown?.gas)}, fees ${moved.fee}${most(this.shown?.fees[0])}; `
      + `to the guardian ${there.filter(p => p.toGuardian).length} payment(s), ${guardian.value} wei${most(this.shown?.guardian)}, fees ${guardian.fee}${most(this.shown?.fees[1])}; the owner to the agent ${this.ownerSends()} payment(s)`);
    this.counted = true;
    return { base, there, moved, guardian };
  }

  /** The network is set up: what was paid is never more than the owner was shown. */
  async compare() {
    const { base, there, moved, guardian } = await this.count();
    expect(there.filter(p => !p.toGuardian), `the agent pays nobody but the guardian on ${this.network}`).toHaveLength(0);
    if (!this.approved) expect(base, `without an approved plan the agent sends no gas from Base for ${this.network}`).toHaveLength(0);
    expect(this.ownerSends(), `${this.network}: how often the owner pays the agent's gas`).toBe(this.approved ? 0 : 1);
    if (!this.shown) return;
    expect(moved.value <= this.shown.gas, `${this.network}: the gas moved from Base is within what was signed`).toBe(true);
    expect(moved.fee <= this.shown.fees[0], `${this.network}: the fees on Base are within what was signed`).toBe(true);
    expect(guardian.value <= this.shown.guardian, `${this.network}: the guardian's money is within what was signed`).toBe(true);
    expect(guardian.fee <= this.shown.fees[1], `${this.network}: the fees there are within what was signed`).toBe(true);
  }

  /** Whatever happened: the way taken and the payments are in the notes, also when the run ended early. Never fails. */
  async finish(): Promise<string[]> {
    if (!this.told) this.chosen();
    if (!this.counted && this.before) {
      const late = new Promise<never>((_, no) => setTimeout(() => no(new Error('no answer in 30 s')), 30_000).unref());
      await Promise.race([this.count(), late]).catch(() => this.notes.push(`${this.network}: the run ended early and the payments couldn't be counted, a test network doesn't answer`));
    }
    return this.notes;
  }

  /**
   * Without a plan the page asks for the fees once: the send button never comes back after the owner's send, and no
   * confirmation dialog shows. Watches until the returned function is called.
   */
  watchAskedOnce(): () => Promise<void> {
    const sends = this.wallet.sent.length, send = this.page.getByRole('button', { name: /^Send .+ from your wallet$/ }), wrong = new Set<string>();
    let on = true, seen = 0;
    const loop = (async () => {
      while (on) {
        if (await this.dialog().isVisible().catch(() => false)) wrong.add('the wallet is asked to confirm fees without a plan');
        // Two looks in a row: the button may stay for a moment while the send is recorded.
        seen = this.wallet.sent.length > sends && await send.first().isVisible().catch(() => false) ? seen + 1 : 0;
        if (seen > 1) wrong.add('the page asks for the fees again after they were sent');
        await new Promise(r => setTimeout(r, 2_000));
      }
    })();
    return async () => { on = false; await loop; expect([...wrong], `Add a network → ${this.network}`).toEqual([]); };
  }
}
