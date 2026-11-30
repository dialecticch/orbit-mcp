// DESIGN HARNESS floating panel — injected into index.html by design/plugin.ts
// on the dev server only. Never part of the production page.
//
//  - ?scenario=<id> on any URL selects a mock scenario (stored in a cookie,
//    then removed from the address bar before the App reads it).
//  - The panel (bottom-right, Alt+D toggles) jumps to every page, switches
//    scenario, opens /sign samples and lists calls the harness refused
//    (live, read-only) or does not model (mock).
(function () {
  "use strict";
  var COOKIE = "orbit_design_scenario";
  var url = new URL(location.href);
  // Each scenario is a different world, so a checkout review the page saved in this
  // browser for one scenario (orbit.checkout.v1:*) means nothing in the next one.
  // Forget those references on a switch, as a fresh browser would have none.
  function setScenario(id) {
    var was = (document.cookie.match(new RegExp("(?:^|; )" + COOKIE + "=([^;]*)")) || [])[1];
    if (was !== undefined && decodeURIComponent(was) === id) return;
    try {
      Object.keys(localStorage).filter(function (k) { return k.indexOf("orbit.checkout.v1:") === 0; })
        .forEach(function (k) { localStorage.removeItem(k); });
    } catch (e) { /* storage blocked */ }
    document.cookie = COOKIE + "=" + encodeURIComponent(id) + "; Path=/; SameSite=Strict";
  }
  var asked = url.searchParams.get("scenario");
  if (asked) {
    setScenario(asked);
    url.searchParams.delete("scenario");
    history.replaceState(history.state, "", url.pathname + url.search + url.hash);
  }

  var seen = { blocked: [], unmodeled: [] };
  var realFetch = window.fetch.bind(window);
  window.fetch = function (input, init) {
    return realFetch(input, init).then(function (res) {
      var tag = res.headers.get("x-orbit-design");
      if (tag) {
        var u = typeof input === "string" ? input : input.url;
        var entry = (init && init.method ? init.method : "GET") + " " + String(u).replace(location.origin, "");
        var list = tag === "blocked" ? seen.blocked : seen.unmodeled;
        if (list.indexOf(entry) < 0) list.unshift(entry);
        if (tag === "blocked") toast("Read-only preview: not sent to staging — " + entry);
        render();
      }
      return res;
    });
  };

  var state = null, safes = [], proposals = [], open = false;
  try { open = localStorage.getItem("orbit-design-panel") === "open"; } catch (e) { /* storage blocked */ }
  var ids = { base: 8453, mainnet: 1, hyperevm: 999, optimism: 10, arbitrum: 42161 };

  function scope(s) {
    if (!s) return "";
    return "&nav_safe=" + encodeURIComponent(s.name) + "&nav_chain=" + s.chain + "&nav_chain_id=" + (ids[s.chain] || 1) + "&nav_address=" + s.safe.toLowerCase();
  }
  function nav(q, s) { return "/?nav_v=1&" + q + scope(s); }
  function b64url(text) {
    var bytes = new TextEncoder().encode(text), bin = "";
    bytes.forEach(function (b) { bin += String.fromCharCode(b); });
    return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
  }

  var css = [
    "#odp{position:fixed;right:12px;bottom:12px;text-align:right;z-index:2147483000;font:12px/1.4 -apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;color:#e8e8ea}",
    "#odp .pill{display:inline-block;background:rgba(20,20,24,.88);border:1px solid rgba(255,255,255,.14);border-radius:999px;padding:5px 11px;cursor:pointer;backdrop-filter:blur(6px);box-shadow:0 2px 10px rgba(0,0,0,.25)}",
    "#odp .pill b{color:#9ad1ff;font-weight:600}",
    "#odp .box{margin-bottom:8px;width:300px;text-align:left;margin-left:auto;max-height:70vh;overflow:auto;background:rgba(20,20,24,.95);border:1px solid rgba(255,255,255,.14);border-radius:12px;padding:10px 12px;box-shadow:0 6px 24px rgba(0,0,0,.35)}",
    "#odp h4{margin:10px 0 4px;font-size:10px;letter-spacing:.08em;text-transform:uppercase;color:#8b8b94;font-weight:600}",
    "#odp a{color:#e8e8ea;text-decoration:none;display:inline-block;margin:1px 8px 1px 0;border-bottom:1px dotted #666}",
    "#odp a:hover{color:#9ad1ff}",
    "#odp select{width:100%;background:#111;color:#eee;border:1px solid #333;border-radius:6px;padding:4px}",
    "#odp .mono{font-family:ui-monospace,Menlo,monospace;font-size:11px;color:#c9c9cf;word-break:break-all;white-space:pre-wrap}",
    "#odp-toast{position:fixed;left:50%;top:14px;transform:translateX(-50%);z-index:2147483001;background:#3a1d1d;color:#ffd9d9;border:1px solid #7a3434;border-radius:8px;padding:8px 12px;font:12px -apple-system,sans-serif;max-width:80vw}",
  ].join("");

  function toast(text) {
    var t = document.getElementById("odp-toast");
    if (!t) { t = document.createElement("div"); t.id = "odp-toast"; document.body.appendChild(t); }
    t.textContent = text;
    clearTimeout(toast.h);
    toast.h = setTimeout(function () { t.remove(); }, 4000);
  }

  function el(tag, attrs, kids) {
    var e = document.createElement(tag);
    Object.keys(attrs || {}).forEach(function (k) { if (k === "text") e.textContent = attrs[k]; else e.setAttribute(k, attrs[k]); });
    (kids || []).forEach(function (k) { if (k) e.appendChild(k); });
    return e;
  }
  function links(pairs) { var d = el("div"); pairs.forEach(function (p) { d.appendChild(el("a", { href: p[1], text: p[0] })); }); return d; }
  function settings(group, item, s) { return nav("nav_page=settings&nav_group=" + group + "&nav_item=" + item, s); }

  function render() {
    var root = document.getElementById("odp");
    if (!root || !state) return;
    root.textContent = "";
    var current = state.mode === "mock" ? (state.scenarios.filter(function (s) { return s.id === state.current; })[0] || {}).label : "staging, read-only";
    if (open) {
      var s0 = safes[0];
      var box = el("div", { class: "box" });
      if (state.mode === "mock") {
        box.appendChild(el("h4", { text: "Scenario" }));
        var sel = el("select");
        state.scenarios.forEach(function (s) { var o = el("option", { value: s.id, text: s.label }); if (s.id === state.current) o.selected = true; sel.appendChild(o); });
        // A new scenario is a new world: drop the old page address (its wallet may not exist there) and open the entry.
        sel.onchange = function () { setScenario(sel.value); var picked = state.scenarios.filter(function (s) { return s.id === sel.value; })[0]; location.assign(location.origin + location.pathname + ((picked && picked.entry) || "")); };
        box.appendChild(sel);
      }
      box.appendChild(el("h4", { text: "Owner console" }));
      box.appendChild(links([["Home", nav("nav_page=home")], ["Agent", nav("nav_page=agent")], ["Portfolio", nav("nav_page=portfolio")], ["Activity", nav("nav_page=activity")],
        ["Rules", nav("nav_page=rules", s0)], ["Billing", nav("nav_page=billing", s0)], ["Settings", nav("nav_page=settings", s0)], ["Approvals", nav("nav_page=approvals", s0)], ["Entry (/)", "/"]]));
      if (proposals.length && s0) {
        box.appendChild(el("h4", { text: "Waiting for a signature" }));
        box.appendChild(links(proposals.map(function (p) { return ["Sign: " + p.id, nav("nav_page=approvals&nav_review_kind=proposal&nav_review_id=" + encodeURIComponent(p.id), s0)]; })));
      }
      box.appendChild(el("h4", { text: "Settings items" + (s0 ? " · " + s0.name : "") }));
      box.appendChild(links([["Catalog", settings("packages", "catalog", s0)], ["Subscription", settings("packages", "subscription", s0)], ["Package access", settings("packages", "package-access", s0)],
        ["Mandate", settings("permissions", "mandate", s0)], ["Gas top-ups", settings("permissions", "gas-top-ups", s0)],
        ["Token transfers", settings("permissions", "token-transfers", s0)], ["Perp markets", settings("permissions", "perp-markets", s0)],
        ["Watchdog", settings("protection", "watchdog", s0)], ["On-chain limits", settings("protection", "on-chain-limits", s0)],
        ["Pending changes", settings("approvals", "pending-changes", s0)], ["Mandate proposals", settings("approvals", "mandate-proposals", s0)],
        ["Wallets & networks", settings("safe", "owners-networks", s0)], ["Add a network", settings("safe", "add-network", s0)], ["Endpoints", settings("safe", "endpoints", s0)],
        ["Recovery", settings("safe", "recovery", s0)], ["Feeds & swappers", settings("safe", "feeds-swappers", s0)],
        ["Safe API key", settings("safe", "api-key", s0)], ["Orbit config", settings("safe", "kit-configuration", s0)],
        ["Orbit version", settings("safe", "orbit-version", s0)]]));
      if (safes.length > 1) {
        box.appendChild(el("h4", { text: "Other Safes" }));
        box.appendChild(links(safes.slice(1).map(function (s) { return [s.name, nav("nav_page=settings", s)]; })));
      }
      box.appendChild(el("h4", { text: "Setup / onboarding" }));
      box.appendChild(links([["Setup (as served)", nav("nav_page=setup")], ["Network choice", nav("nav_page=setup&nav_section=network")]].concat(s0 ? [["Setup of " + s0.name, nav("nav_page=setup", s0)]] : [])));
      if (state.sign_available) {
        box.appendChild(el("h4", { text: "/sign page (landing site)" }));
        var msg = "Orbit setup check\nSafe: 0xF00D00000000000000000000000000000000BA5E\nThis message proves you control an owner wallet. It moves no funds.";
        box.appendChild(links([["Message", "/sign/#v=1&kind=message&text=" + b64url(msg)],
          ["Proposer approval", "/sign/#v=1&kind=delegate&chain=8453&delegate=0xDeaDBeef00000000000000000000000000000001&safe=0xF00D00000000000000000000000000000000BA5E"],
          ["Broken link", "/sign/#v=1&kind=message"]]));
      }
      var list = state.mode === "live" ? seen.blocked.concat((state.blocked || []).map(function (b) { return b.method + " " + b.path; })) : seen.unmodeled;
      list = list.filter(function (v, i) { return list.indexOf(v) === i; });
      box.appendChild(el("h4", { text: state.mode === "live" ? "Refused (read-only)" : "Not modeled in mock" }));
      box.appendChild(el("div", { class: "mono", text: list.length ? list.slice(0, 12).join("\n") : "none yet" }));
      root.appendChild(box);
    }
    var pill = el("div", { class: "pill", title: "Alt+D" });
    pill.appendChild(document.createTextNode("Design · "));
    pill.appendChild(el("b", { text: state.mode }));
    pill.appendChild(document.createTextNode(" · " + (current || "")));
    pill.onclick = function () { toggle(); };
    root.appendChild(el("div", {}, [pill]));
  }
  function toggle() {
    open = !open;
    try { localStorage.setItem("orbit-design-panel", open ? "open" : "closed"); } catch (e) { /* storage blocked */ }
    render();
  }

  function boot() {
    var style = document.createElement("style"); style.textContent = css; document.head.appendChild(style);
    document.body.appendChild(el("div", { id: "odp" }));
    document.addEventListener("keydown", function (e) { if (e.altKey && (e.key === "d" || e.code === "KeyD")) toggle(); });
    realFetch("/__design/state").then(function (r) { return r.json(); }).then(function (s) { state = s; render(); });
    realFetch("/api/console/list_safes", { method: "POST", headers: { "Content-Type": "application/json" }, body: "{}" })
      .then(function (r) { return r.ok ? r.json() : []; }).then(function (s) { safes = Array.isArray(s) ? s : []; render(); }).catch(function () {});
    realFetch("/api/pending").then(function (r) { return r.ok ? r.json() : {}; }).then(function (p) { proposals = (p && p.proposals) || []; render(); }).catch(function () {});
  }
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", boot); else boot();
})();
