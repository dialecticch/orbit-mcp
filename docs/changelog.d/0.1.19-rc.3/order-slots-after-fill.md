### Perps and stop-loss

- A stop-loss on the book no longer uses up one of a market's three order slots. In 0.1.19-rc.2, three filled orders with stop-losses could leave no slot for the order that closes the position.
- When a close finds no free slot (`slots_full`), the answer names the order in each slot, and that cancelling one makes room. Stop-losses already in place stay in place.
