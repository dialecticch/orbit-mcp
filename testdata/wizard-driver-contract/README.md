# The onboarding wizard's driver contract

**One artifact, THREE consumers, no single owner.** The wizard UI (Kit-core),
the driver endpoint (policy-35), and the chat rail that renders the same state
as text all consume `samples.json`: the adapter tests parse those payloads
verbatim, the endpoint tests assert its responses match their shape, and the
text renderer's tests render them. **When the sides disagree, the argument
happens in this file** — before wiring, while it is cheap — instead of at
integration, where a mock has already taught a wrong shape to whoever approved
it.

Ruled by the CTO, 2026-08-26, after the UI observed that its own three mock
fixtures had become the only description of the contract anyone was reviewing.

## Field semantics

`stages[]` — **the rail, as data.** Already ordered and already filtered to
what applies. The UI renders it as given: it does not reorder, filter, or fill
gaps, and it holds **no stage list of its own**. An adopted Safe legitimately
has fewer stages and no `ownership_transferred` — its owners already are the
owners.

`stages[].id` — the machine's identifier. A key, and the thing the UI keys a
screen on. Never parsed for meaning.

`stages[].label` — **the machine's own words.** A label composed in the UI
would be a second description of one fact, and the first to go stale.

`stages[].status.kind` — one of:

| kind | means | why it exists separately |
|---|---|---|
| `pending` | not started, queued | without it the rail says "running" for stages that have not begun — claiming work is underway when nothing is |
| `active` | running now, unattended | |
| `waiting` | stopped for a human; carries `on` and `actor` | |
| `done` | finished | |
| `skipped` | **could not run THIS TIME**; carries `reason` | a skip must never read as work that happened. On a rail whose whole vocabulary is a tick, "done" is a lie with no room to hedge. Note the scoping: a step that by design NEVER runs is **absent** from the rail, not eternally skipped — an every-run skip row is a permanent line of noise explaining a stage that does not exist. `CuratorKeyMinted` left the machine that way when mint-at-install was ruled |
| `failed` | terminal for now; carries `reason` and `actor` | "failed" without an actor sends everyone to read logs |
| `contradicted` | the disk receipt and the chain **disagree**; carries `receipt_says` and `chain_says` | `unverified` means *we could not check*; this means *we checked and got two different answers*. On a rail that is the difference between "unknown, proceed with care" and "stop, something is wrong with this Safe". Said aloud the gap is starker still: *"I couldn't confirm the Safe was deployed"* versus *"your receipt says 0xAAA and the chain says 0xBBB"* — a reader with no pixels acts differently on those. Structured as two fields, not one sentence, because both renderers must show two facts. The runner's `StepVerdict::Contradicted` never advances; neither does this |
| `could_not_observe` | Orbit **could not see**; carries `why` and `actor` | `StepVerdict::Unknown` had no kind to render as, and a chain with no provider makes EVERY stage this — a class of misconfiguration, not a corner. It borrows none of the three it might have: `pending` says not-started, which is the could-not-observe/not-started collapse the envelope refuses one layer up, happening *inside* the rail; `failed` claims a terminality nothing established; `waiting` needs an `on` naming a human move nobody has identified. When the reader's move differs, the vocabulary grows rather than borrows — the same argument that gave `contradicted` its own kind |

`stages[].authority` — `auto` or `needs_owner_signature`. **The browser cannot
compute this**: it depends on whether the operator is sole owner, and deriving
it client-side would put a second opinion about authority in the UI.

`stages[].receipt.source` — `verified_on_chain` | `from_disk_receipt` |
`unverified` (which **must** carry `why`). **A tick without provenance is a
claim of unknown standing**: it renders a config-derived assumption and a
freshly-read chain fact identically.

`stages[].receipt.detail` — free-form `string → string`, rendered as-is. The
wizard never re-words the machine's facts.

**The closed vocabularies are enumerated in `samples.json` under `vocabularies`** — `actor` (`kit | user | curator`), `authority`, `receipt_source` — because they previously lived only inside the renderers' own match arms, and the third `actor` token was unguessable from the samples alone. Each list is asserted equal to the set the samples exercise, in both directions, so the enumeration cannot drift from the data it describes. `status.kind` is deliberately NOT listed there: every renderer derives it from the samples, and a declared list would be the second opinion that derivation was ruled in to remove.

`current_stage_id` — **the machine's choice**, not a cursor the UI keeps. This
is what makes resume the *same screen* as live progress rather than a second
code path: a crashed server, a closed tab, a run started on the CLI all land
mid-rail because the machine says where.

**Renamed from `active_stage_id`** — it shared a word with `status.kind:
"active"` and meant something different. The cursor points at where the rail
IS, and it frequently names a stage whose kind is `waiting` or `pending`. It is
deliberately NOT required to point at a stage of kind `active`; only that the
id exists in the rail.

### ⚠ `active` is not observable mid-run today

`run_quick_setup` is one blocking call that publishes no progress: nothing
says "step 4 is executing right now". An endpoint queried **while a run is in
flight** would read the same receipts a pre-run query reads and report the
running stage as `pending` — could-not-observe reported as not-started, on the
wizard's headline promise.

The resolution is the runner publishing progress as each step begins, so
`active` is real (policy-35's machine block). The cheaper alternative —
"`active` appears only when the endpoint is served by the process running the
run" — is **rejected**: it makes `pending` mean two things, and a field with
two meanings is the shape every honesty rule in this repo exists to remove.

**Until that lands, a wizard built assuming `active` arrives during a run will
look frozen at exactly the moment it is working hardest.**

`complete` — **the machine's**, not `stages.every(done)`. A rail can be
complete *with* a skipped stage, and deriving it in the UI would make the
surface least able to answer decide whether a skip counts.

### The working-kit facts (screen 6): `safe`, `tier`, `first_swap`

Three fields the completion screen states and neither renderer computes. All
three are **optional on the wire and absent-when-None** — the absence is a
fact in its own right, and each has its own sentence rather than collapsing
into a neighbouring one.

`safe` — **the deposit address**, and the only field here that is gated on
another. It appears **only on a complete rail**, refused otherwise by all
three consumers. Mid-run the Safe can exist without being the user's yet — the
operator may still be its sole owner — so an address offered early invites
money into a Safe the reader does not control. It is a structured field for
the reason `operator` is, one step more expensive: mining an address out of
receipt prose is what no renderer can do safely, and a wrong DEPOSIT address
is the most expensive lie this contract could carry. Malformed is refused,
never repaired, padded, or dropped to null.

`tier` — the recorded plan answer, **verbatim**, from the closed set the
record boundary itself accepts (`free`, `basic`, `pro`). A wire value outside
that set describes an answer no tool could have written, so it is invented
rather than observed and is refused. `None` means **never asked**, which is
not any of the three answers and is said as its own sentence.

`first_swap` — the first-swap line, `{ "state": "available" | "checking" |
"unavailable" }`, where `unavailable` **must** carry a non-empty `why`:
"unavailable" alone reads as a verdict about Orbit when it is a retryable
fact about the market or the RPC, and blank counts as missing on the same rule
as `skip_without_reason`.

**Absence here is the build dimension, and it is the subtle one.** No
`first_swap` at all means **this build does not probe swaps** — the quote
adapters are write-gated, so a read-only Orbit cannot ask. Every renderer says
that in its own words as *not checked in this build*: never *cannot swap*,
which claims a verdict nobody reached, and never a `checking` no probe backs,
which is a spinner in vocabulary form. **Not yet is not the same as cannot**,
and that distinction applies to the build a user is running as much as to the
state of their Safe.

The three states plus absence are all exercised by the samples, so — like
`status.kind`, and unlike `actor` — the vocabulary is **derived by every
renderer rather than declared**. `vocabularies.$first_swap_state` records that
choice so a reader does not mistake it for an omission.

### A reason states WHY, never restates the status

Ruled 2026-08-26, after a reason string reading "…so the mandate ceremony is
skipped". Composed into a row whose kind is *already* `skipped`, that says the
status twice and the cause never — and the cause is the only thing the field
carries. The ratified string is "a signed global mandate already covers this
Safe, so signing again is not needed on this run" (0.1.1: owner words, #47): it names the cause, and "on
this run" carries the could-not-run-**this-time** scoping that separates a skip
from an absence.

**Which kinds get it mechanised is decided by a criterion, not by a list** —
see `reason_discipline` in `samples.json`, which both suites derive from rather
than hardcoding a kind. The criterion is *can a **correct** reason contain the
word*: where it never can, the word is always a restatement; where it can, the
ban fails on correct prose, and a test that fails on correct prose teaches
people to edit tests instead of code. `skipped` passes it. `failed` does not —
"the transaction failed on chain" is a genuine cause. `not_started` does not
either, on the envelope proposal's own argument: the valuable `why` is the one
separating "you have not started" from "you started somewhere else".

The same rule binds the RENDERERS, not just the wire: the text rail used to
prefix a skip's reason with "could not run:", which put the status in the
marker column, a paraphrase of it in the tail, and the cause third.

## `required_facts` — how parity is checked without owning the copy

W14 asks that "for every state class in the contract file, both renderers have a
defined presentation, asserted." The obvious reading — an expected line per kind
per renderer — was **rejected** (CTO, 2026-08-26): this file's first principle is
*the machine's facts, never re-worded*, and copy stored here would make every
wording tweak a countersigned schema change. Two renderers should not read alike;
a text rail is not a stepper.

So the contract fixes the **facts**, never the sentence carrying them:

- **`verbatim`** — per status kind (and per receipt source), the field values
  that must appear in a rendering. `contradicted` must show both
  `receipt_says` and `chain_says`; `skipped` its `reason`; `failed` its
  `reason`; `waiting` its `on`; an `unverified` receipt its `why`.
- **`distinguishable`** — for enum-valued fields, the assertion is that the
  values are **told apart**, not that the wire token is printed. Render one
  stage once per value and assert N values give N distinct outputs.

And the kind list itself is **derived from this file** by both renderer suites —
never enumerated locally. A local list is a second opinion about the contract,
kept in the suite whose job is to notice the contract moving; it stays green
exactly when it should not. A kind added here now fails any renderer without a
case for it.

**One caveat, stated rather than papered over.** The SPA suite renders no DOM,
so on that side these facts are asserted to survive *parsing* — the half that
lives on its side of the boundary. Whether they reach the screen is the standing
browser pass. The text rail is a pure string function and asserts the rendering
half directly.

### The cross product is where the checks go blind

Every mechanism in this file is defined **per token** or **per kind**. Two
defects have now lived in the space between them, and neither was visible from
either axis:

- `said_aloud_possessive` rendered **"(your's move)"** — correct for "the
  curator" and "Orbit", wrong for the reader, whose possessive is irregular.
  It survived because no sample had ever combined a `user` actor with a status
  that renders it.
- `anchored` declared `status.failed.actor.user` with **no sample exercising
  the pair**, so that anchor ran over zero stages and passed both halves; and
  `status.waiting.actor.user` had the opposite hole, no negative half at all.
  Blind in *opposite* halves, which is why a glance across the block read as
  covered — the complementarity was the camouflage.

So `anchored` now asserts both directions and **both halves**, and where a
negative half cannot exist the actor is **declared constant** rather than left
as a check standing where no check can run — `status.waiting.actor` is `user`,
because `waiting` means stopped for a human and `user` is the only human in the
vocabulary. Declaring it is what keeps "no negative half" and "cannot have one"
from being the same observation.

Anchor entries are also selected **by shape** (`status.<kind>.actor.<token>`)
rather than by excluding known metadata names: the exclusion list needed
editing every time the block gained a key, and the third one was read as an
anchor within a minute of being added.

## The third consumer: the chat rail

`src/onboard/rail.rs` renders the same payloads as text (W14/W15), for an agent
driving this flow with no browser. It parses through the same refusals — text is
*less* forgiving than pixels here, not more, because a reader with no rail to
glance at has only these words. Its output is pinned as a golden string in its
own tests, so a wording change shows up in a diff rather than in someone's
terminal.

## `must_be_refused`

These are not edge cases to handle gracefully. **The endpoint must never emit
them and the adapter must never accept them** — each is a place where a
repair would put a confident wrong thing on screen. The adapter throws,
naming the stage and the field.

## Changing this file

Any of the three consumers may propose; the others countersign or contest field by field;
the CTO arbitrates. **Add the sample first, then the code** — a status or a
field that exists in one implementation and not in this file is exactly the
divergence this artifact was created to prevent.
