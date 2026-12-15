# Portfolio building blocks

1. Import from `./blocks` (styles come with it) inside the console's `.v15` area: `TokenIcon`, `Sunburst`, `LineChart`, `HoldingsTable`, plus the `usd` and `share` helpers.
2. `TokenIcon token={{symbol, chain, address}}` picks a web3icons mark by contract address only; with no address it uses the network's own coin, on `chain:'hyperliquid'` the coin name. Otherwise it shows two letters. Use `markColor(token)` for chart colours.
3. `Sunburst groups={[{key,label,color,items:[{key,label,detail,value,color,token}]}]}` draws types inside and holdings outside. `LineChart points={[{label,value}]}` puts the oldest point first. Both work by keyboard (arrows, Home and End; Enter pins; Escape clears) and give screen readers a summary.
4. `HoldingsTable rows={Holding[]} types={[{key,label,color}]}` has the type key, sorting by Asset, Network and Value, rows that open to show each place, and the layout under 760 px. Values are dollars; `null` means no price.
5. To see it all with made-up data, run `./node_modules/.bin/vite --config src/blocks/demo/vite.demo.config.ts` in `src/owner/web` (port 5391). Run the tests with `vitest run src/blocks`. Keep `THIRD-PARTY-NOTICES.md` and the `@license` line in `tokenIconData.ts`, and rebuild icons only with `tools/extract_icons.py`.
