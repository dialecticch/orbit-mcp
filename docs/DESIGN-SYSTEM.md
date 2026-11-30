# Makina X design system — A · Quiet

Status: approved direction, 2026-09-08. This is the visual and interaction source of truth for new features and UI changes. Functional contracts remain in [CANONICAL.md](CANONICAL.md); design never changes transaction authority or readiness gates. Existing screens migrate when touched, not through unrelated rewrites. This supersedes older visual prescriptions for a continuous gather form and stage sidebar; it does not supersede their functional contracts.

## Current rules — 0.1.5 (5 Nov 2026)

These rules supersede anything conflicting below, including the September 22 rules (centered task column, neutral primary, 440–480px column, phase label in the footer). Functional contracts still come from [CANONICAL.md](CANONICAL.md). Reference build: the owner console in `src/owner/web/src/console/` with the UI kit in `console/ui/`. The prototype in `src/owner/web/design/proto/` is a read-only spec.

**Shell and layout**
- Standard dashboard shell: a left sidebar (Overview, Activity, Portfolio, Packages, Rules, Billing, Settings) and a sticky top bar with the Safe switcher, agent status (with Pause), the Needs-you bell and the "N Changes to approve" chip. The chip renders nothing at zero.
- Content is left-aligned and up to 1200px wide, never centered in the viewport. White cards (`.v-card`, hairline border, 12px radius) sit on the #f7f7f7 canvas. Every page starts with `PageHead` (title, an optional one-line lede, the page's own actions).
- Tokens live in `console/ui/v15.css` (`--v-*`, plus the chart palettes) and are scoped to the shell root `.v15`. Page styles go in `console/ui/pages-*.css`, scoped to their page. Older panels hosted in a card sit in `.v-card-body.v-legacy`; they are reframed, not rewritten.

**Colour and type**
- At most one red primary (`.v-btn.primary`) per screen. Otherwise red only means "needs attention": counts on the bell and sidebar, errors, the D3 hold warning. Links are neutral (text colour, underlined), never red or blue.
- Section titles are sentence case. No all-caps labels or letter-spaced eyebrows. Britti Sans 400/500; tabular numerals for amounts.
- Charts: colour follows the entity, everywhere it appears. Asset types use the validated categorical `--c1`..`--c5`. Networks use greys `--g1`..`--g3`. Never reuse a categorical colour for a different entity on another chart.
- Tokens are shown as their symbol and a letter mark (`TokenChip`, `LetterMark`) until signed token metadata (B12) ships. No logos from unsigned sources, and no guessed names.

**The approval tray ("Changes to approve")**
- Every edit (Rules, Packages, Billing) collects in one tray and is approved together. Steps, in the backend's order: a signature (the agent's limits), a one-time registration ("Let Orbit send changes to your Safe app"), one Safe transaction per network, and a wait (for example "Activating your plan"). Each step says what kind of step it is and what the owner does.
- Status is live and comes from the backend: the Safe transaction shows "Waiting for your wallets in the Safe app", then "1 of your 2 wallets approved…" only when Orbit read the count. Never invent counts, times or progress. If it can't be read, say so and keep checking.
- The tray reuses the existing ceremonies (`SignCeremony`, `ProposerApprove`, `CheckoutHost` with `embedded`). It adds order and status lines and never adds signatures or setup steps (see "No added user friction").
- The older Approvals page stays for its tools and points to "Changes to approve" with a notice at the top.

**Wording**
- The Safe is always "a Safe smart wallet that you control". Never imply other people: no co-owners, signers or team. The owner's several wallets on one Safe are "your wallets".
- Plain words for non-financial users. No raw calls, ids, hashes or protocol jargon in the main view. Errors say what happened, that nothing changed, and what to do next.

**Onboarding**
- The stepper sits in the top bar: Choose · Protect · Fund · Prepare · Approve. The task column is left-aligned and 520px wide, under the same shell look.

Older sections below are kept as history. Where they conflict with this section, this section wins.

## Current rules — September 22, 2026

These rules supersede conflicting historical neutral-primary, vertically centered layout, top-phase and technical-disclosure guidance below. Apply to initial setup, add-chain and owner portal. Current scope is desktop; mobile redesign/testing is out of scope unless requested.

- Calm, horizontally centered task column anchored 40px below the header; never vertically centered in unused viewport space. Compact left-aligned facts and recipient rows; 24px between groups, 8–12px within groups. Keep shared spacing, typography and colors across screens.
- Each page answers: what is happening, what must I decide, what do I do next? Routine diagnostics, repeated caveats and raw call/argument dumps belong with the agent/backend, not another disclosure toggle.
- At most one red primary action with white text. Usually no more than two workflow alternatives: exceeding this triggers a relevance review, not removal of necessary controls. Group alternatives in an action row and status copy separately. No loose text buttons scattered between paragraphs.
- Familiar contextual utilities (copy, refresh, edit, remove a draft row) use the shared icon button. Give each a descriptive accessible name, hover title, visible keyboard focus and adequate hit area. Retain copied/busy/failed feedback. Put row utilities beside their row and refresh beside the status it checks.
- Utility geometry: 20×20px glyph centered inside a 44×44px button. No flex shrinking, inherited text-button gap or row padding may distort it. Verify actual computed dimensions/alignment in recipient rows, address cards and status controls; a base CSS declaration alone is not evidence.
- Keep text for Pay, Approve, Execute, Download backup/batch, Skip, Add, and unfamiliar or consequential recovery actions. Icons must not disguise spending, resubmission or destructive actions. The only viable recovery action can remain a text primary button.
- Eliminate duplicate and state-irrelevant actions before adding icons. Saved-transaction recovery belongs only when the file is unavailable or a recovery error exists. Auto-polling may retain explicit refresh; never repeat a send merely to check status.
- One unnumbered phase label in the footer on every wizard page. Conditional steps make fixed N-of-M counts misleading. Separate network choice from Safe choice; never ask twice.
- Make the actionable identity prominent: proposer on proposer setup, funding recipient on funding. Other Safe context is a compact secondary row. Addresses stay full and copyable; link to the correct chain explorer where known. Bridge recipients use their destination chain. Unknown chains get no guessed link.
- Approval reviews group packages, configuration, feeds, recipients and limits into labelled facts. Remove raw ABI prose and repeated targets, but preserve amounts, repeatability, material warnings and real exclusions. Deduplicated calls are not missing requirements; local configuration is not a Safe transaction. Dropped requirements must be resolved before approval.
- Funding baseline is not a ceiling: include effective setup gas, credential principal/preparation, guardian needs and a retained buffer, less existing balances without double counting. Unknown costs stay unknown. This rule does not authorize payment.
- Update shared production components and the review gallery together. Initial setup and add-chain share the design, not their state: preserve prefilled configuration, funding choices, exact execution checks, protection readiness and completion context.
- Before handoff, visually inspect rendered screenshots with vision, not only code or DOM. Flow-wide design passes cover every scoped page, add-chain variants and crowded/error/pending states; scroll long reviews. Check spacing, alignment, contrast, clipping, action hierarchy, keyboard names and explorer chains. Fix visual defects and recheck affected screenshots. Reuse unaffected transaction evidence; styling checks are not financial E2E acceptance.

The sections below preserve earlier context; conflicting details yield to these current rules.

## Foundations

Calm, centered, one task at a time. Use bundled Britti Sans throughout, regular 400 and medium 500 weights. Reserve the bundled Dialectic font exclusively for the literal ORBIT product title in wizard and owner headers. Title: 38px/1.12 desktop, 30px mobile; body: 15px/1.5; supporting information: 13px/1.5, never below 12px. Editable mobile inputs: at least 16px. Exact technical values also use Britti Sans, with tabular numerals and wrapping. Always show full addresses without shortcuts; preserve exact amounts and limits.

Use a 4px rhythm: 8/12px small gaps, 16px control padding, 24px between groups, 32px page gutters (24px mobile). Normal task column: 440–480px. Expanded transaction details may use more width only when the information benefits. Primary controls: 48px high, pill radius, neutral contrasting fill. Selection rows: 16px radius, subtle border, explicit radio/checkbox state. Details use spacing and labeled rows, not nested cards.

Tokens live in `src/owner/web/src/styles.css` and `quiet.css`. Use the Dialectic palette: red #e92c2c, soft red #ef5252, grey #a4a4a4, light grey #d9d9d9, dark grey #404042, dark #26252b and deep dark #1c1b20. Light backgrounds use neutral tints #f7f7f7 and #eeeeee; light text uses #26252b/#404042. Dark backgrounds use #1c1b20/#26252b and text #d9d9d9/#a4a4a4. Quiet primary controls remain neutral with inverse foreground; selected/focus accents use red. Errors retain explicit text and a readable red shade (#bd2020 on light); success and waiting use neutral tones with textual state cues. Follow system appearance unless explicitly selected. No decorative gradients, shadows, illustrations or green success treatment on ordinary future steps. Fonts are local build assets embedded into the single-file owner page so offline operation makes no remote font request.

## Layout and components

- Onboarding occupies the page: small ORBIT identity, network context, one active question/action, one milestone. No workspace tabs, sidebar, status strip or introductory screen before the first useful question.
- Milestones: Choose → Protect → Fund → Prepare → Approve. They describe phases, not click counts or percent complete. Question substeps must retain entered answers when going back.
- Separate Safe choice, connection type, endpoint, owner entry, threshold and final input review. Ask optional questions only when relevant. Preserve server validation and submit the existing payload once after review.
- Each view has one primary action. Secondary Back and optional details remain quiet. Do not invent Continue during work; show a transaction-start action only where the current authorization boundary requires it.
- Native inputs and labels, visible keyboard focus, minimum 44px touch targets. Inline errors appear after interaction or Continue. Explain a disabled action when its reason is not evident.
- Do not impose hidden overflow, fixed heights or text shrinking to force no scrolling. Core content should fit a 720px desktop or 844px phone view; expanded evidence and enlarged text may scroll naturally.

## Expanded details: structured information

“See more”, “Review”, and similar disclosures must not reveal prose walls. Start with a short summary, then grouped definition rows (label/value), an ordered list of distinct calls, or a table for genuine comparisons. Group costs, identities, permissions, simulation and receipts separately. Do not nest decorative panels. Preserve exact amounts, assets, networks, recipients, limits, hashes and source values. Long opaque diagnostics belong under an explicitly labeled technical disclosure; never substitute a JSON dump for the primary permission review. Do not infer labels, fee quotes or safety guarantees missing from the response.

Funding must distinguish native gas reserve, current credential quote and later subscriptions. A spending cap is not a quoted price. When no quote exists, display “Not quoted” rather than promising ETH/USDC alternatives. A historical quote must not become a UI constant. Keep the destination and network visible before copying or funding.

The onboarding gas target uses the operator default from Gas Top Up for the selected chain (Base: 0.0005 ETH), less the current balance. Package charges remain additional. Show supported networks directly, with unavailable connections disabled. Optional ERC20 setup may start with USDC and a verified sole Safe owner; all recipients remain editable. An empty selection continues without ERC20 Transfers and can be changed later through owner approval.

## State patterns

- Progress: name the current operation and last completed prerequisite, with optional structured receipts. No invented percentage. Pending, running, waiting, failed and unreadable are different states.
- Error: concise cause, responsible actor when known, one viable next action; preserve exact evidence separately. Unknown transaction outcome must retain the duplicate-submission guard and advise checking confirmation.
- Approval: identify network and full Safe address; list permission changes, recipient/limit rows and simulation evidence before proposal/export. Agent actions may run within installed permissions without each owner signature. Proposal is not execution; completion requires confirmed execution and verified readiness.
- Recovery: create key → download actual backup → acknowledge saved. Pause updates while backup is exposed. Never replace an existing key after a download failure.
- Completion: use verified state, provide the next useful action. No invented successful payment, registration or transaction.

## Acceptance checklist

- [ ] Matches Quiet tokens and hierarchy in light/dark at 1024, 736, 390 and 320px.
- [ ] One active task, one primary action; essential controls visible at normal viewport size.
- [ ] Back preserves answers; relevant fields validate before advancing; final server payload/gates unchanged.
- [ ] Expanded details are grouped/scannable and retain exact evidence; no prose or JSON wall as primary review.
- [ ] Full addresses/units/network context remain accessible, with no horizontal overflow.
- [ ] Keyboard focus, touch targets, zoom and long values work without clipping.
- [ ] Waiting/errors/unknown outcomes, backup pause and owner execution gates retain correct behavior.
- [ ] Preview fixtures clearly identify sample data and cannot reach production services.
- [ ] Record rendered states, checks and material limitations. Design approval does not authorize a release.

## Feedback log and maintenance

2026-09-08: User selected A · Quiet over B · Focus. Full-screen, one-input/action views replace the crowded onboarding workspace. User explicitly rejected prose walls inside expanded details; use labeled rows, grouped calls and concise summaries. Preview controls must be visible and independent of host-only integrations, and clearly outside product UI.

For subsequent user feedback, update this document's relevant rule and append a dated entry describing the decision and scope. Link here from project guidance rather than duplicating tokens/rules. Apply accepted feedback to future features and to the current scoped implementation. Do not silently reopen approved direction decisions or imply release authorization.

2026-09-08 (independent review follow-up): completion uses structured reported checks and a direct readiness action, never a blanket ready claim or reference to absent steps. Private-RPC entry includes optional three-step provider acquisition help for the selected network and a clear public alternative. Repeat autonomous-use consequences when proposing an instruction root, not only during earlier input review.

2026-09-09: User rejected the permission views as cluttered and text-heavy. Manage shows a compact active summary, with editing in its own view. Show each market once, put action/precision/root evidence in closed disclosures, and keep only one primary action for the current step. Preserve full recipient addresses and exact amounts; remove repeated caveats and implementation prose.

2026-09-09 (approval): User approved the simplified UI: “simplified UI looks great”. Preserve this minimal direction; visual-only changes do not require repeating functionality acceptance.

2026-09-10: Extend the same Quiet treatment through recovery, funding, optional permissions, proposer waiting and package preparation. Rate-limit or unknown states retain the current task context and disable dependent actions; they must not imply a completed human action needs repeating. The recovery file includes both managed keys, downloaded only by the user and followed by an explicit saved acknowledgement.

Feed context belongs in a collapsed “Selected feeds” disclosure beside mandate review. It is an informational snapshot of the selected manifests, separate from signed mandate terms and execution authority. Show addresses on their chain, wrap long values on narrow screens, and report unavailable context without asking users to retype token lists. Preparation uses one status message; retain progress during service waits and disable dependent actions.

2026-09-10 (ORBIT identity): User approved Dialectic colors and Britti Sans everywhere in wizard and owner UI, reserving Dialectic for the ORBIT header wordmark. Apply only presentation, font assets and product title; preserve Quiet layout and all app behavior. This aligns Dialectic identity without changing authorization, navigation or state logic. User explicitly requires this before RC22 and asks for focused build/font/render checks, without repeating unchanged functional acceptance.

## 2026-09-10: preparation, delivery and action destinations

Preparation uses one visible ordered list of the returned stages, with short
label/status rows. The phase belongs above the heading in the content column.
Completed, skipped, pending, active, waiting, unknown and failed remain distinct.
Only an active stage animates; a pending stage never implies work is running.
Reduced motion keeps the same status text with a static mark. Package preparation
uses its three actual prerequisites in the same row style, without duplicating
the deployment list or deriving an active substep from a general running flag.
Receipts and hashes stay in closed details. At 1280×720 and 390×844, ordinary closed
content should fit; long errors, expanded receipts and zoom scroll naturally.

Always offer Wizard and Chat. Preference and browser reachability are separate:
a hosted or unknown connection produces a concise notice, never a rewritten
choice or an invented tunnel. Recovery is prepare file → actual retrieval → saved
acknowledgement. A host file alone is incomplete. Direct private download does
not require an age public key; age wrapping is optional. The combined file has
encrypted keystores and paired passwords, so anyone holding it can access the keys.

A human action has one concise CTA to the verified network, Safe, contract or
transaction when that destination exists, plus the exact copyable inputs and how
completion is detected. Centralize supported destinations in chain metadata.
Use the nearest supported page with brief navigation when no precise link exists;
never invent a deep link. Wizard ceremonies stay inside the wizard. Headless
contract actions use the selected chain's supported contract interface. Owner
signatures (EIP-191 messages and the proposer approval) use Orbit's signing
page, which signs only those two kinds. Opening a destination,
downloading a batch or signing does not establish execution or activation.

## 2026-09-11: understandable choices and recoverable errors

Explain unfamiliar concepts where the user first needs them: a Safe holds funds
under owner control; a network connection is used to read and send transactions.
Package choices include a short purpose, alongside required/optional status;
never imply selection has purchased a subscription or granted active authority.
Label known agent and guardian recipients from their exact reported addresses,
while preserving full addresses and describing other recipients neutrally.

Before confirming permissions, show the important consequence without requiring
an expanded disclosure: token amounts are agent-selected and repeatable without
a spending cap; fixed gas amounts can repeat and are not total spending limits.
Keep owner approval/activation and the exact settings revision unchanged.

Show actionable preparation and selection errors before the existing retry
action, retaining the original cause and technical evidence. An unknown outcome
must still prevent duplicate submission. Distinguish resolving a prerequisite
from merely checking readiness again; do not infer actions from error prose.
Address-copy controls name their destination and announce success/failure to
assistive technology. These rules apply to human-facing chat guidance as well as
wizard text. Rationale: make decisions and recovery understandable without
adding screens, hiding authority or changing execution behavior.
