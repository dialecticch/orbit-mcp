### Setup guidance
- Setup asks for the agent's gas in one sentence the user can act on: the amount, the network and the address. While gas is missing, `run_quick_setup` answers with it (`gas_needed`, `tell_the_user`) instead of an error.
- Choosing chat records Base in the same call, because it is the only network a first setup can start on. Moving from the owner page to chat continues where setup was, instead of starting over.
- Once the owner's setup approval is prepared, `verify_setup` and `get_reviewed_batch_status` name the step that finishes that setup. They no longer suggest preparing another one.
- The approval step names only the way in use: the Safe app queue, or the file.
- When the network can't be read before the Safe is created, setup waits and can be tried again. It no longer reads as a failed setup.
- Before a Safe exists, `get_balances` and `get_portfolio` say that no Safe is set up yet.
- New users are no longer offered a Safe they already have: setup creates a new one, which can have the same approval keys.
- An access code that isn't valid says how to get one.
