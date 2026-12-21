### Hyperliquid

- A Hyperliquid move approved in a review now gets the same checks and the same confirmation as one sent directly. Until Hyperliquid confirms it, it reads "Sent, not confirmed yet" (`sent_waiting_for_hyperliquid`); don't send it again.
- After an approved order closes a position, Orbit clears the stop-loss and take-profit orders it left on that market, as it already did after a direct close.
