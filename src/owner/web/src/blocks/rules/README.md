# Rules page logic (no look)

Every function returns a reason code, never a sentence: the owner still approves the words.

1. `checkReceivingAddress(raw, network, known)` gives `verdict` (typing / refused / confirm / ok) and `code`: empty, partial, no_0x, bad_characters, too_long, zero_address, checksum_typo, own_wallet, already_listed, look_alike (with `differs` positions) or ok (with `alsoListedOn`). `known` lists the person's own Orbit wallets and every listed wallet.
2. `parseLimit`, `worth`, `convert` and `checkLimits` cover share and fixed limits as in DIA-5405 draft 2. They use whole cents and basis points, always round down, and return findings with `level` refused or hint. The balance states (`read` with new money, `no_money`, `unread`) and the base come from Orbit. `decide(key, findings, orbitVerdict)` lets Orbit's answer win and flags when the page disagreed.
3. `searchMarkets(markets, query, chosen)` matches the exact symbol, then symbols that start with or contain the query, then common names. `toggleMarket(markets, chosen, symbol, max)` takes `max` from Orbit's answer; with `null` it adds nothing (`limit_unknown`).
4. Tests: `vitest run src/blocks/rules`. They include design tests 6, 10, 17 and 18.
5. Open: Orbit doesn't send the market bound to the page yet, and the share fields and the balance answer are design only (DIA-5405). The answer shapes here are the page's proposal.
