### Hyperliquid

- A Hyperliquid move approved in a review now gets the same checks and the same confirmation as one sent directly. Until Hyperliquid confirms it, it reads "Sent, not confirmed yet" (`sent_waiting_for_hyperliquid`); don't send it again.
- After an approved order closes a position, Orbit clears the stop-loss and take-profit orders it left on that market, as it already did after a direct close.
- When an order turns a position from long to short or back as it is sent, Orbit now cancels the stop-loss and take-profit it placed for the old side. Your own orders stay. If a cancel fails, the activity list says so. An order that waits on the market and turns the position later is not covered yet: the old orders stay until Orbit's next completed action there.
