// SPDX-License-Identifier: UNLICENSED
pragma solidity 0.8.24;

// Test fixture for tests/e2e_manage_loss_roundtrip.rs (#81). Its runtime
// bytecode is LossyVault.runtime.hex, built with `forge build --use 0.8.24`
// (deployedBytecode.object).

interface IToken {
    function transferFrom(address, address, uint256) external returns (bool);
    function transfer(address, uint256) external returns (bool);
}

/// Test-only ERC-4626-shaped vault that keeps 0.4% of every deposit — a real,
/// in-transaction loss below a 50 bps module limit. Installed with
/// anvil_setCode over the fixture vault on a fork. Storage lives under a
/// hashed base slot so it never collides with the replaced contract's state.
contract LossyVault {
    address constant ASSET = 0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913;
    uint256 constant LOSS_BPS = 40;
    bytes32 constant BASE = keccak256("orbit.test.lossy-vault.shares");

    function _slot(address o) internal pure returns (bytes32) {
        return keccak256(abi.encode(o, BASE));
    }
    function balanceOf(address o) public view returns (uint256 v) {
        bytes32 s = _slot(o);
        assembly { v := sload(s) }
    }
    function _set(address o, uint256 v) internal {
        bytes32 s = _slot(o);
        assembly { sstore(s, v) }
    }
    function asset() external pure returns (address) { return ASSET; }
    function decimals() external pure returns (uint8) { return 6; }
    function totalAssets() external pure returns (uint256) { return 0; }
    function deposit(uint256 assets, address receiver) external returns (uint256 shares) {
        require(IToken(ASSET).transferFrom(msg.sender, address(this), assets), "pull");
        shares = assets * (10_000 - LOSS_BPS) / 10_000;
        _set(receiver, balanceOf(receiver) + shares);
    }
    function redeem(uint256 shares, address receiver, address owner) external returns (uint256) {
        _set(owner, balanceOf(owner) - shares);
        require(IToken(ASSET).transfer(receiver, shares), "push");
        return shares;
    }
    function previewRedeem(uint256 s) external pure returns (uint256) { return s; }
    function convertToAssets(uint256 s) external pure returns (uint256) { return s; }
    function maxDeposit(address) external pure returns (uint256) { return type(uint256).max; }
    function maxRedeem(address o) external view returns (uint256) { return balanceOf(o); }
    function maxWithdraw(address o) external view returns (uint256) { return balanceOf(o); }
}
