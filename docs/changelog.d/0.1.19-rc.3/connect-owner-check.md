### Connecting an existing Safe

- `configure_safe` connects only a Safe that answers on the network. An address with no wallet, a contract that isn't a Safe, or a network that can't be read is refused with the next step, and nothing is saved.
- Its answer lists the wallet's approval keys (`approval_keys`), for the user to check that they are their own. If Orbit already knows the user's approval key and it doesn't control the wallet, the wallet is refused.
- If Orbit can't confirm that a connected wallet is the user's, it shows no address to copy and asks for no money for it: in chat (`list_safes`, `get_onboarding_status`, `get_first_action`, and any other answer or refusal that would ask for money) and on the owner page (top bar, Overview, Portfolio, Billing, Settings and setup). They say so instead, and that setup creates a new wallet.
- Nothing changes for a wallet Orbit created, a restored state folder or a wallet that was already configured.
