### A Safe that was never set up

- A connected Safe that was never set up with Orbit no longer pauses its network. Before, Orbit recorded that Safe's failed reading as a network problem, which also held back sends, closes and bridge claims of every other Safe on that network. A pause already saved for such a Safe goes away by itself at the next network check that agrees. A real disagreement between network connections still pauses everyone.
- `health_check` says when a Safe was never set up.
