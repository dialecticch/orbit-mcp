### Hyperliquid

- While your agent is paused, in Orbit or on the network, it can't change leverage or margin on Hyperliquid. The one exception is the same or a lower leverage on cross margin. If Orbit can't read whether the agent is paused, the change waits too.
- While paused, a new stop-loss or take-profit is still placed, but the older one stays as well. The first check after the pause cancels an older one that Orbit placed with an order; one you set yourself is replaced the next time you set it.
- Cancelling a stop-loss or take-profit also waits while your agent's access is paused on the network.
