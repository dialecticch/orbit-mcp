import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, type Locator, type Page } from '@playwright/test';
import { ACCESS_CODE, OWNER, type Chain, type World } from './world.js';
import { WALLET_NAME, type TestWallet } from './wallet.js';
import { NetworkFees } from './fees.js';

/**
 * The owner on the owner page: each method is one thing a person does, found
 * the way they find it (by the words on screen), and each waits for what the
 * person then sees. Long waits are Orbit working on its own (creating the
 * Safe, preparing the setup), bounded so a stuck step fails with its name.
 */
export class Owner {
  /**
   * Product faults seen on the way that a person can get past (download
   * again, press again). A flow ends with `test.fixme` naming them, so the
   * rest of the flow still runs and is checked.
   */
  readonly faults: string[] = [];

  /** Adding a network: the fees signed for and paid. */
  fees: NetworkFees | null = null;

  constructor(readonly page: Page, readonly world: World, readonly wallet: TestWallet) {}

  button(name: string | RegExp) {
    return this.page.getByRole('button', { name, exact: typeof name === 'string' });
  }

  /**
   * The limits signature: “Approve with your wallet” (step 1 of 2; step 2, the setup, follows without another click),
   * or “Sign and approve” where the spending plan goes in the same signature.
   */
  signButton() {
    return this.button(/^(Approve with your wallet|Sign and approve)$/);
  }

  /** On a flaky connection: a button of a step that comes back after a failed save is pressed again. Off everywhere else. */
  patient = false;
  /** On a flaky connection the page can read for minutes before it shows a button. Everywhere else: the usual limits. */
  private get slow() { return this.patient ? { timeout: 300_000 } : {}; }
  /** What a person presses meanwhile, when the page offers its own retry. */
  meanwhile: () => Promise<void> = async () => {};
  /** Those presses, with the step's own words. */
  readonly pressedAgain: string[] = [];

  /** Presses `button` and waits for `next`. Only when `patient`: pressed again once it stood there for ten seconds, three times at most. */
  private async pressOn(button: Locator, next: Locator, what: string, timeout: number) {
    await button.click(this.slow);
    if (!this.patient) return;
    const end = Date.now() + timeout;
    let since = 0, more = 0;
    while (!(await next.isVisible())) {
      if (Date.now() > end) throw new Error(`timed out waiting for what follows ${what}`);
      if (!(await button.isVisible()) || !(await button.isEnabled({ timeout: 1_000 }).catch(() => false))) since = 0;
      else if (!since) since = Date.now();
      else if (Date.now() - since >= 10_000) {
        if (more >= 3) throw new Error(`${what} was pressed again 3 times and is offered again`);
        const words = (await button.evaluate(b => (b.closest('section') as HTMLElement | null)?.innerText ?? '', undefined, { timeout: 1_000 }).catch(() => '')).replace(/\s+/g, ' ').trim();
        // The step can move on between the look and the press: then nothing was pressed.
        if (await button.click({ timeout: 5_000 }).then(() => true, () => false)) {
          this.pressedAgain.push(`${new Date().toISOString().slice(11, 19)} ${what}, ${++more} of at most 3 (${words.slice(-220)})`);
          console.log(`pressed again ${this.pressedAgain.at(-1)}`);
        } else if (await button.isVisible()) throw new Error(`${what} could not be pressed again`);
        since = 0;
      }
      await this.meanwhile();
      await this.page.waitForTimeout(500);
    }
  }

  /** The owner's clicks on the page, by the words on what they pressed (buttons and links, trusted clicks only). */
  readonly clicks: string[] = [];

  /** The limits were signed from “Approve with your wallet”: the setup signature (step 2 of 2) asks by itself. */
  private stepTwoBySelf = false;
  /** The wallet's signature count once the limits were signed (the setup's signature is the next one). */
  private limitsSignedAt = 0;

  /** Start counting the owner's clicks; call before `open`. Survives reloads (the script runs on every document). */
  async countClicks() {
    await this.page.exposeBinding('__orbitClick', (_source, label: string) => { this.clicks.push(label); });
    await this.page.addInitScript(() => {
      document.addEventListener('click', e => {
        if (!e.isTrusted) return;
        const hit = (e.target as Element | null)?.closest?.('button, a, [role="button"]') as HTMLElement | null;
        if (hit) (window as unknown as { __orbitClick: (l: string) => void }).__orbitClick((hit.innerText || hit.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim());
      }, true);
    });
  }

  /** The wallet's message signatures so far (the limits text, the setup's code). */
  signatures() {
    return this.wallet.calls.filter(c => c.method === 'personal_sign').length;
  }

  /** The test wallet in the wallet list; the list animates in, so a click that finds it moving is tried once more by force. */
  async pickWallet() {
    const pick = this.button(new RegExp(WALLET_NAME));
    await pick.click({ timeout: 15_000 }).catch(() => pick.click({ force: true }));
  }

  async open() {
    await this.page.goto(this.world.orbit.ownerUrl);
  }

  async accessCode(code = ACCESS_CODE) {
    await expect(this.page.getByText('Do you have an Orbit access code?')).toBeVisible();
    await this.page.getByLabel('Access code').fill(code);
    await this.button('Accept Terms and continue').click();
  }

  async connectWallet() {
    await expect(this.page.getByText('Set up your Orbit wallet.')).toBeVisible();
    await this.button('Connect wallet').click();
    await this.pickWallet();
    await expect(this.page.getByText(OWNER)).toBeVisible();
  }

  /** The optional own-connection link: the owner's own Base endpoint (here the fault relay). */
  async ownConnection(url: string) {
    await this.button('Use your own network connection').click();
    await this.page.getByLabel('Your Base connection address').fill(url);
    await this.button('Save connection').click();
    await expect(this.page.getByText('Your connection is saved.')).toBeVisible();
  }

  async continueWithWallet() {
    await this.button('Continue with this wallet').click();
  }

  async createAgentWalletAndBackup() {
    await this.button('Create my agent’s wallet').click();
    // The heading is “Your agent’s wallet is ready. Save its backup.”, or “Save your backup.” once the page has reconnected.
    await expect(this.page.getByRole('heading', { name: /Save (its|your) backup\.$/ })).toBeVisible({ timeout: 120_000 });
    const download = this.page.waitForEvent('download');
    await this.button('Download backup').click();
    expect((await download).suggestedFilename()).toMatch(/\.json$/);
    const saved = this.button('I’ve saved it, continue');
    if (!(await saved.waitFor({ timeout: 10_000 }).then(() => true, () => false))) {
      this.faults.push('after “Download backup” the file downloads but the screen returns to its first state (no “I’ve saved it, continue”); the owner has to download again');
      const again = this.page.waitForEvent('download');
      await this.button(/^Download (backup|again)$/).click();
      await again;
    }
    await saved.click();
  }

  /** The gas send from the owner's wallet to the agent's wallet. */
  async fundAgent() {
    await expect(this.page.getByText('Fund your agent.')).toBeVisible({ timeout: 120_000 });
    const before = this.wallet.sent.length;
    const send = this.button(/^Send .+ from your wallet$/);
    // The amount is read from the network first; the button comes once it is known.
    await expect(send).toBeVisible({ timeout: 300_000 });
    await send.click();
    // A page opened without a connected wallet (setup started by the agent) asks to connect first.
    const pick = this.button(new RegExp(WALLET_NAME));
    if (await pick.waitFor({ state: 'visible', timeout: 3_000 }).then(() => true, () => false)) {
      await this.pickWallet();
      await this.page.waitForTimeout(2_000);
      if (this.wallet.sent.length === before && await send.isVisible()) await send.click();
    }
    await expect.poll(() => this.wallet.sent.length, { message: 'the wallet sent the gas' }).toBeGreaterThan(before);
    await expect(this.page.getByText('Your agent’s wallet is funded.')).toBeVisible({ timeout: 180_000, ...this.slow });
    await this.button('Start Orbit setup').click(this.slow);
  }

  /** The package choice: Gas Top Up on (the default), anything in `off` turned off. */
  async choosePackages(off: string[] = []) {
    await expect(this.page.getByText('Approve your setup.')).toBeVisible({ timeout: 600_000 });
    // The heading comes first; “Change” only once Orbit's state is read.
    const choose = this.page.getByText('Choose your packages.');
    await this.pressOn(this.button('Change').first(), choose, '“Change”', 300_000);
    await expect(choose).toBeVisible(this.slow);
    const gas = this.page.getByRole('checkbox', { name: /Gas Top Up/ });
    await expect(gas).toBeChecked(this.slow);
    for (const name of off) {
      const box = this.page.getByRole('checkbox', { name: new RegExp(name) });
      if (await box.isChecked()) await box.uncheck();
    }
    const allows = this.page.getByText('What your agent can use');
    await this.pressOn(this.button('Continue'), allows, '“Continue” on the packages', 300_000);
    await expect(allows).toBeVisible({ timeout: 300_000 });
    await expect(this.page.getByText('Gas Top Up').first()).toBeVisible(this.slow);
  }

  async limits(dollars = '1000', care: 'Cautious' | 'Balanced' | 'Active' = 'Cautious') {
    await this.page.getByLabel('Amount in US dollars').fill(dollars, this.slow);
    await this.page.getByRole('radio', { name: new RegExp(care) }).check(this.slow);
    await this.pressOn(this.button('Continue to approve'), this.signButton().first(), '“Continue to approve”', 300_000);
  }

  /**
   * The owner's signature on the limits (and, where Orbit offers it, on the
   * spending plan in the same signature).
   */
  async signSetupApproval() {
    const before = this.signatures();
    const sign = this.signButton();
    await expect(sign).toBeVisible({ timeout: 300_000 });
    const label = (await sign.first().innerText(this.slow)).trim();
    await sign.first().click(this.slow);
    this.stepTwoBySelf = label === 'Approve with your wallet';
    await expect.poll(() => this.signatures(), { message: 'the wallet signed the limits' }).toBeGreaterThan(before);
    this.limitsSignedAt = before + 1;
  }

  /** Whether the setup approval (step 2 of 2) starts by itself: the limits were signed from “Approve with your wallet”. */
  setupStartsBySelf(): boolean { return this.stepTwoBySelf; }

  /** Whether the wallet has signed anything after the limits (the setup's own signature), however fast it came. */
  signedAfterLimits(): boolean { return this.signatures() > this.limitsSignedAt; }

  /**
   * The setup batch, approved from the connected wallet: the owner signs, the agent sends and pays. After the limits were
   * signed from “Approve with your wallet”, the wallet is asked by itself once the setup is prepared (step 2 of 2), so
   * nothing is pressed; otherwise the owner presses it.
   */
  async approveBatch() {
    const signed = () => this.wallet.calls.filter(c => /^(personal_sign|eth_signTypedData_v4|eth_sendTransaction)$/.test(c.method)).length;
    if (this.stepTwoBySelf) {
      this.stepTwoBySelf = false;
      // The next message signature after the limits is the setup's, however fast Orbit prepared it.
      const asked = await expect.poll(() => this.signatures(), { message: 'the wallet was asked for the setup by itself (step 2 of 2)', timeout: 600_000 }).toBeGreaterThan(this.limitsSignedAt).then(() => true, () => false);
      if (asked) return;
      this.faults.push('after the limits were signed from “Approve with your wallet”, the setup (step 2 of 2) was not asked by itself; the owner had to press again');
    }
    await expect(this.button('Approve with your wallet')).toBeVisible({ timeout: 600_000 });
    // On the limits-first screen the same button signs the limits, then the setup once Orbit has prepared it.
    const both = await this.page.getByRole('heading', { name: 'Sign your limits first.' }).isVisible();
    const before = signed();
    await this.button('Approve with your wallet').click();
    await expect.poll(signed, { message: 'the wallet approved the setup batch', timeout: both ? 600_000 : 120_000 }).toBeGreaterThan(before + (both ? 1 : 0));
  }

  /**
   * The “Turn on protection.” screen, shown when Orbit could not turn protection on under the setup approval (for
   * example because network fees moved past what the owner approved). Returns the screen's text once it is shown.
   */
  async protectionPlan(timeout = 600_000) {
    const screen = this.page.locator('section[data-stop="watchdog-plan"]');
    const heading = screen.getByRole('heading', { name: 'Turn on protection.' });
    // Higher fees can leave the agent's wallet short of protection's own fees: the page first asks the owner to
    // add to it. That stop is expected product behaviour; the harness stands in for the owner's send on the fork.
    const topUp = this.page.locator('section[data-stop="fund"]').filter({ has: this.page.getByRole('heading', { name: 'Add to your agent’s wallet' }) });
    await expect(heading.or(topUp.getByRole('heading'))).toBeVisible({ timeout });
    if (!(await heading.isVisible())) {
      await this.gasArrives('base');
      await topUp.getByRole('button', { name: 'Check balance' }).click();
    }
    await expect(heading).toBeVisible({ timeout });
    return (await screen.innerText()).trim();
  }

  /** The owner presses the screen's own button (“Turn on protection”, or “Approve and turn on protection” when the wallet is asked). */
  async turnOnProtection() {
    const screen = this.page.locator('section[data-stop="watchdog-plan"]');
    const press = screen.getByRole('button', { name: /^(Approve and turn on protection|Turn on protection)$/ });
    await expect(press).toBeEnabled({ timeout: 120_000 });
    await press.click();
  }

  readyHeading() {
    return this.page.getByRole('heading', { name: /^(Your Orbit is ready\.|Your agent is ready|Setup steps complete\.)$/ });
  }

  /**
   * Once setup is done, an empty Orbit wallet is asked for first (“Fund your Orbit wallet.”); the owner
   * says they'll add funds later, as a person who funds afterwards does. Then the page must say ready.
   */
  async readyOrFundLater(timeout: number): Promise<boolean> {
    // When the balance can't be read, the page offers “Continue” instead, which means the same.
    const unread = this.page.locator('section[data-stop="funds-unread"]').getByRole('button', { name: 'Continue', exact: true });
    const later = this.patient ? this.button('I’ll add funds later').or(unread) : this.button('I’ll add funds later');
    if (!(await this.readyHeading().or(later).first().waitFor({ timeout }).then(() => true, () => false))) return false;
    if (await later.isVisible()) await later.click();
    return this.readyHeading().waitFor({ timeout: 60_000 }).then(() => true, () => false);
  }

  /** Protection turns on and setup reads as finished. */
  async ready(timeout = 600_000) {
    await expect(this.readyHeading()).toBeVisible({ timeout });
  }

  /**
   * Once Orbit itself says setup is done: does the page say so too, by itself
   * within `withinMs`, or only after a reload? What it shows instead is kept.
   */
  async readyOnceOrbitIsDone(withinMs = 180_000): Promise<{ byItself: boolean; afterReload: boolean; shown: string }> {
    const shown = async () => (await this.page.locator('main, body').first().innerText()).replace(/\s+/g, ' ').slice(0, 300);
    if (await this.readyOrFundLater(withinMs)) return { byItself: true, afterReload: true, shown: '' };
    const stuck = await shown();
    await this.page.reload();
    const afterReload = await this.readyOrFundLater(60_000);
    return { byItself: false, afterReload, shown: afterReload ? stuck : `${stuck} | after a reload: ${await shown()}` };
  }

  // ── after setup ────────────────────────────────────────────────────────────

  async nav(name: 'Overview' | 'Activity' | 'Portfolio' | 'Packages' | 'Rules' | 'Billing' | 'Settings') {
    await this.button(name).first().click();
  }

  /**
   * Settings → Add a network → `network`, up to the owners screen. Returns
   * what that screen shows of the owner's wallet (the source Safe's owners
   * should be carried over).
   */
  async startAddingNetwork(network: 'Ethereum' | 'HyperEVM'): Promise<{ ownerShown: boolean }> {
    const paid = this.fees = new NetworkFees(this.page, this.world, this.wallet, network);
    const other = this.button('Send them from another wallet');
    const cont = this.button('Continue');
    const owners = this.page.getByText('Which address will own your Orbit wallet?');
    const finishing = this.page.getByRole('heading', { name: 'Finishing your setup.' });
    // With the agent's Base wallet able to pay, the picker shows the fees and one “Add <network>” button instead.
    // While the fees are read the button stands disabled and can turn into another choice; only an enabled one is taken.
    const add = this.page.getByRole('button', { name: `Add ${network}`, exact: true, disabled: false });
    for (let attempt = 1; ; attempt++) {
      const leave = this.button(/^Back to (Settings|Overview)$/);
      if (await leave.isVisible()) await leave.click();
      const stay = this.button('Leave');
      if (await stay.isVisible().catch(() => false)) await stay.click();
      await this.nav('Settings');
      // The row's name carries its explanation too (“Add a network Orbit sets up a wallet for you on another network.”).
      await this.button(/^Add a network\b/).click();
      await expect(this.page.getByText('Which network would you like to add?')).toBeVisible();
      await this.page.getByRole('radio', { name: new RegExp(network) }).check();
      // With the agent short of gas on Base, the choice of where the gas comes from replaces Continue.
      await expect(other.or(cont).or(add).or(finishing).first()).toBeVisible({ timeout: 180_000 });
      if (!(await finishing.isVisible())) break;
      // The page's route at that moment (the owner token, if the hash carries one, is cut).
      const hash = new URL(this.page.url()).hash.replace(/token=[^&]*/g, 'token=…');
      this.faults.push(`Add a network → ${network}: right after choosing the network the page shows “Adding ${network}… Finishing your setup · Activate your setup: Complete · Turn on protection: Running…” (another setup's last screen) before anything was done on ${network}${attempt > 1 ? ', again after going back to Settings' : ''} (page at ${hash || 'no hash'}, ${new Date().toISOString()})`);
      if (attempt > 1) throw new Error(`Add a network → ${network} opens on another setup's last screen`);
      await this.button('Back to Settings').click();
      await this.page.waitForTimeout(30_000);
    }
    await paid.mark();
    if (await cont.isVisible()) await cont.click();
    else if (await add.isVisible()) {
      // Add approves the fees shown, if there are any; where Orbit offers it, the plan and the limits go in one signature first.
      await add.click();
      const sign = this.signButton();
      await expect(other.or(owners).or(sign).or(paid.dialog()).first()).toBeVisible({ timeout: 180_000 });
      // Approving the plan on its own asks the wallet once, for exactly these fees.
      if (await paid.dialog().isVisible()) {
        await paid.sign();
        await expect(other.or(owners).or(paid.dialog()).first()).toBeVisible({ timeout: 180_000 });
        if (await paid.dialog().isVisible()) await paid.sign();
      } else if (await sign.isVisible()) { paid.together = true; await this.signSetupApproval(); }
    }
    await expect(other.or(owners).first()).toBeVisible({ timeout: 180_000 });
    if (await other.isVisible()) await other.click();
    await expect(owners).toBeVisible({ timeout: 120_000 });
    paid.chosen();
    const field = this.page.getByLabel('Your wallet address');
    const typed = (await field.count()) ? await field.first().inputValue() : '';
    const ownerShown = typed.toLowerCase() === OWNER.toLowerCase() || await this.page.getByText(OWNER, { exact: false }).first().isVisible();
    return { ownerShown };
  }

  /**
   * Under the approved fees Orbit moves the agent's gas from Base to the new network. Each fork is its own
   * chain, so nothing sent on the Base fork ever lands on another: the harness stands in for the arrival and
   * gives the agent's wallet (the one operator key, on every network) gas on the new network's fork.
   */
  private async gasArrives(chain: Chain) {
    const agent = JSON.parse(readFileSync(join(this.world.state, 'keystore', 'operator.json'), 'utf8')).address as string;
    const address = agent.startsWith('0x') ? agent : `0x${agent}`;
    const have = BigInt(await this.world.rpc(chain, 'eth_getBalance', [address, 'latest']));
    const gas = 10n ** 18n;
    if (have < gas) await this.world.rpc(chain, 'anvil_setBalance', [address, `0x${gas.toString(16)}`]);
  }

  /**
   * The rest of adding a network: owners (carried over), the packages and a confirm on a setup-plan network
   * (HyperEVM), gas (when the owner sends it), fee top-ups, limits, approval. Orbit already connects to every
   * fork, so no connection is asked for.
   */
  async finishAddingNetwork(network: 'Ethereum' | 'HyperEVM') {
    const field = this.page.getByLabel('Your wallet address');
    if ((await field.count()) && !(await field.first().inputValue())) await field.first().fill(OWNER);
    await this.button('Continue').click();
    if (this.fees!.approved) {
      // Orbit's own transfer first, so it is really made and counted; the arrival is the harness's either way.
      this.fees!.notes.push(`${network}: the agent's gas ${await this.fees!.gasLeftBase(180_000) ? 'left its Base wallet' : 'did not leave its Base wallet within 3 minutes'}`);
      await this.gasArrives(network === 'Ethereum' ? 'mainnet' : 'hyperevm');
    }
    // The steps that follow depend on the network and on where the gas comes from: the owner's wallet
    // (“Fund your agent.”, send) when no plan pays it, or the agent's Base wallet under the approved fees (no send). Each is done
    // once, as the page shows it.
    const connection = this.page.getByRole('heading', { name: 'Connect to your network.' });
    const packages = this.page.getByRole('heading', { name: 'Choose your packages.' });
    const confirm = this.page.getByRole('heading', { name: 'Confirm your setup.' });
    const send = this.button(/^Send .+ from your wallet$/);
    const fees = this.page.getByText('Fee top-ups.');
    const sign = this.signButton();
    const approve = this.button('Approve with your wallet');
    // Once the gas is there and nothing else is being read, the page offers to create the wallet with its own button.
    const start = this.button('Start Orbit setup');
    let started = false, planned = false, confirmed = false, sent = false, feesDone = false, signed = false;
    for (;;) {
      let next = approve.or(connection);
      if (!planned) next = next.or(packages);
      if (!confirmed) next = next.or(confirm);
      if (!signed) next = next.or(sign);
      if (!feesDone) next = next.or(fees);
      if (!sent) next = next.or(send);
      if (!started) next = next.or(start);
      await expect(next.first()).toBeVisible({ timeout: 900_000 });
      if (await approve.isVisible()) break;
      if (await connection.isVisible()) {
        // Orbit's add-network context says it has a connection for each fork, so this screen must not show.
        this.faults.push(`Add a network → ${network}: the page asks “Connect to your network.” although Orbit already has a connection for ${network}`);
        throw new Error(`Add a network → ${network} asks for a connection Orbit already has`);
      }
      if (!planned && await packages.isVisible()) {
        // The packages this network offers, preselected from the Base wallet's; Continue stands disabled until they are read.
        await this.page.getByRole('button', { name: 'Continue', exact: true, disabled: false }).click({ timeout: 300_000 });
        planned = true;
        continue;
      }
      if (!confirmed && await confirm.isVisible()) { await this.button('Continue to agent wallet').click(); confirmed = true; continue; }
      if (!signed && await sign.isVisible()) { await this.signSetupApproval(); signed = true; continue; }
      if (!feesDone && await fees.isVisible()) { await this.button('Continue').click(); feesDone = true; continue; }
      if (!started && await start.isVisible()) { await start.click(); started = true; continue; }
      if (!sent && await send.isVisible()) {
        const before = this.wallet.sent.length;
        await send.click();
        await expect.poll(() => this.wallet.sent.length, { message: 'the wallet sent the gas' }).toBeGreaterThan(before);
        sent = true;
      }
    }
    this.fees!.ownerPaid(sent);
    await this.approveBatch();
  }
}
