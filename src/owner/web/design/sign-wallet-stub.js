// DESIGN HARNESS (mock mode only): a FAKE injected wallet for the /sign page,
// so its "Check your wallet…" and "Done" screens can be designed without a
// real wallet. It signs nothing: every "signature" is an obviously fake,
// fixed placeholder. Served at /sign/__design-wallet.js by design/plugin.ts.
(function () {
  "use strict";
  if (window.ethereum) return; // a real extension is present: leave it alone
  var FAKE_ACCOUNT = "0xF00D000000000000000000000000000000000001";
  var FAKE_SIG = "0x" + "de".repeat(32) + "ad".repeat(32) + "1b";
  window.ethereum = {
    isDesignStub: true,
    request: function (args) {
      var m = args && args.method;
      return new Promise(function (resolve, reject) {
        setTimeout(function () {
          if (m === "eth_requestAccounts" || m === "eth_accounts") return resolve([FAKE_ACCOUNT]);
          if (m === "eth_chainId") return resolve("0x2105");
          if (m === "wallet_switchEthereumChain") return resolve(null);
          if (m === "personal_sign" || m === "eth_signTypedData_v4") return resolve(FAKE_SIG);
          reject(Object.assign(new Error("design stub: " + m + " not supported"), { code: 4200 }));
        }, 900);
      });
    },
    on: function () {}, removeListener: function () {},
  };
})();
