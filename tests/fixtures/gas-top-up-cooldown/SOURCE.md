# Gas Top Up with a minimum interval: template fixture

`instructions-x/gas-top-up.yaml` and `blueprints-x/transfer/transfer-native.yaml` are copied
byte for byte from `MakinaHQ/makina-test-integrations` at
`e0fd2f4721e13a22c2a393c6767d4ecec3c46549` (branch `gas-top-up-min-interval`; both files are
unchanged since `6368fc382ff85cad2ec31723835a53e1e2ed8d96`).

The pinned transpiler compiles the rate-limited leaf
(`unwrap_and_transfer_native_fixed_cooldown`, eight calls) from them in hermetic lib tests
(`src/instructions/cooldown_fixture.rs`). `instructions/`, `blueprints/` and the empty
`token-lists/prod-token-list.json` exist only because the transpile step requires them.
