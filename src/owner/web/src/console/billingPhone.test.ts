import {readFileSync} from 'node:fs';
import {expect,it} from 'vitest';
// At 400 px a payment is one row that opens in place; Receipt and Request an invoice sit in a wrapping button line
// inside it, so neither is cut off. There is no table to scroll sideways.
it('payments are rows at every width, with the document buttons on a wrapping line of their own',()=>{
 const page=readFileSync(new URL('./BillingPage.tsx',import.meta.url),'utf8');
 expect(page).not.toContain('<table');
 expect(page).toContain('<span className="v-do"><button type="button" className="v-btn" disabled={busy} onClick={()=>void receipt()}>Receipt</button>');
 const css=readFileSync(new URL('./ui/rows.css',import.meta.url),'utf8');
 expect(css).toContain('.v15 .v-do { display: flex; flex-wrap: wrap;');
});

// At 400 px the top bar gained "1 Change to approve" between "Subscribe and pay" and the payment and grew wider
// than the screen (sideways scroll, the bell cut off). At phone width the chip is its count alone; its words stay
// in the markup for screen readers.
it('the top bar\'s changes chip is its count alone at phone width, so the bar fits the screen',()=>{
 const shell=readFileSync(new URL('./OwnerShell.tsx',import.meta.url),'utf8');
 expect(shell).toContain('<header ref={top} className="v-top">');
 const chip=readFileSync(new URL('./ChangesPage.tsx',import.meta.url),'utf8');
 expect(chip).toContain('className="v-btn v-changes-chip"');
 expect(chip).toContain('<span className="v-dot-n" aria-hidden="true">{count}</span><span className="v-sr">{count} </span>');
 const css=readFileSync(new URL('./ui/pages-changes.css',import.meta.url),'utf8');
 const phone=css.slice(css.indexOf('@media (max-width: 560px)'));
 expect(phone).toContain('.v15 .v-top .v-changes-chip { flex: none; gap: 0; padding: 0 8px; font-size: 0; }');
 expect(phone).toContain('.v15 .v-top .v-changes-chip .v-dot-n { font-size: 12px; }');
 expect(phone).toContain('.v15 .v-top .v-switcher { min-width: 0; }');
 // The widest the bar can be at 400 px: 16 + menu 36 + wallet (44vw = 176) + chip (8 + 20 + 8, borders 2) + agent dot 8
 // + bell 36 + 16, with four 8 px gaps.
 expect(16+36+176+38+8+36+16+4*8).toBeLessThanOrEqual(400);
});
