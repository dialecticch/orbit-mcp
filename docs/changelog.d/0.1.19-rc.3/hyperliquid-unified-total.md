### Portfolio

- A Hyperliquid account in unified or portfolio-margin mode now counts all of its USDC, once. The portfolio total used to count only the part held as margin and leave out the free USDC. In these modes the spot balance is the whole account (Hyperliquid's own rule), so the perp account value and the values of declared venues are shown as part of it (`counts_toward_nav: false`, with the reason) and not added. The total, and Hyperliquid's part of it, can go up after the upgrade without any money having moved.
- That step is never shown as a gain: "since yesterday" is left out for such an account, with the reason, until there is a day of new history. In `get_history`, points counted the old way carry `old_count: true` and the answer says not to compare them with the others. Stored history isn't rewritten.
- The history over all wallets has a total only from the time every wallet has a reading, and none for a time when one of them has no reading. It used to give the sum of the others. So after a wallet or network is added, earlier points have no total for all wallets together; each wallet's own history is unchanged.
- USDC borrowed under portfolio margin is subtracted.
- When the account mode can't be read, or a spot balance in Hyperliquid's answer can't be read, the total says it is partial and why.
- Limits don't change: they never used this total.
