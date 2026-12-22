### Hyperliquid

- A Hyperliquid price that moves, or an account value that moves with it, no longer pauses your actions. Orbit reads prices over two connections. When the price moved between the two reads, Orbit took that for a connection problem and paused everything on HyperEVM. It now checks the order against both prices. If a spot purchase fits only one of them, Orbit refuses that one order and says so.
- A pause saved for this reason lifts by itself at Orbit's next check.
