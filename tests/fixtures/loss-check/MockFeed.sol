// SPDX-License-Identifier: UNLICENSED
pragma solidity 0.8.24;

// Test fixture for tests/e2e_manage_loss_roundtrip.rs (#81). Its runtime
// bytecode is MockFeed.runtime.hex, built with `forge build --use 0.8.24`
// (deployedBytecode.object).

/// Test-only Chainlink-shaped feed: answers the value and decimals stored at
/// two hashed slots (set with anvil_setStorageAt), always fresh. Installed with
/// anvil_setCode over a real feed on a fork to move a price.
contract MockFeed {
    bytes32 constant ANSWER = keccak256("orbit.test.mock-feed.answer");
    bytes32 constant DECIMALS = keccak256("orbit.test.mock-feed.decimals");

    function decimals() external view returns (uint8 d) {
        bytes32 s = DECIMALS;
        uint256 v;
        assembly { v := sload(s) }
        d = uint8(v);
    }
    function latestRoundData()
        external
        view
        returns (uint80, int256 answer, uint256, uint256, uint80)
    {
        bytes32 s = ANSWER;
        assembly { answer := sload(s) }
        return (1, answer, block.timestamp, block.timestamp, 1);
    }
    function description() external pure returns (string memory) { return "mock"; }
    function version() external pure returns (uint256) { return 4; }
}
