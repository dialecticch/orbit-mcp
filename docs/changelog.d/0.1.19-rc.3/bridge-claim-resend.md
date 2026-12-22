### Bridges

- A bridge claim the network refused (for example because the agent's wallet had no gas there) is sent again until it goes through. Before, Orbit stopped after three tries and the money waited for someone to claim it by hand. A claim given up on that way by an earlier version is picked up again after the upgrade.
- Orbit sends the same signed transaction again, so at most one can go through. It signs a new claim only when the first one can no longer land and the transfer is still unclaimed.
- A refused claim no longer reads "Claim sent." It says the claim was not sent, and names missing gas when that is the reason (`held_by: "needs_gas"`).
