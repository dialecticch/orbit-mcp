### Gas

- Adding several networks is more dependable: Orbit asks for the price of moving gas less often.
- If Orbit can't get that price for a network, it says so, sends nothing for that network, and asks you to try again in a minute. With an approved spending plan that covers this network, you aren't asked to send the gas yourself meanwhile.
- The gas amount shown for the other networks can be a little higher than the price at that moment. What isn't needed stays in your agent's wallet.
- For agents: `get_onboarding_status` then has `operator_funding.gas_route_offer.reason: "route_price_pending"`. Follow its next step before you ask the person to send gas. A spending plan refused with `gas_price_unavailable` can be tried again in a minute.
