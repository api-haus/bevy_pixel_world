# 02 — Cellular automata

This document defines the per-cell update rules and the static material model they read. It is the "falling sand" half at its smallest scale: what one cell does in one tick. It assumes the spatial hierarchy, the cell layout, and the master loop from [00 — Architecture](00-architecture.md), and it stops at the edge of the single tile — how many tiles run at once, in what order, and with what grid jitter is [03 — Parallel scheduling](03-parallel-scheduling.md). The whole movement model reduces to one primitive, the *swap*, applied under a per-state decision rule and a density predicate, with every "coin flip" drawn from a stateless hash so the result is reproducible and order-independent.

## The material model

A **material** is the static descriptor a cell's `material` index selects (see the Cell table in [00](00-architecture.md#data-model)). It is shared by every cell of that substance and never changes at runtime; all per-cell variation lives in the cell, not here. The rules in this document read the physics state, density, dispersion, and the air-behaviour fields; the remaining fields are read by other passes and are named here only so the descriptor is complete in one place.

| Field | Type | Role | Read by |
|-------|------|------|---------|
| `name` | text | Human label for the substance. | tooling |
| `palette` | 8 colors | Gradient from the surface shade (index 0) to the deep shade (index 7); a cell's depth selects one entry for shading. | rendering — [09](09-rendering.md) |
| `state` | physics state | Selects the movement rule: one of *solid, powder, liquid, gas*. | this document |
| `density` | small integer | Mass per cell; governs which material sinks into which. Higher sinks through lower. | this document |
| `dispersion` | small integer | Horizontal-flow enable for liquids: a positive value lets a blocked liquid spread sideways. | this document |
| `air_resistance` | small integer | Floatiness: a $1/N$ per-tick chance to skip moving entirely ($0$ disables). | this document |
| `air_drift` | small integer | Wind: a $1/N$ per-tick chance to take a sideways step while falling ($0$ disables). | this document |
| `ignition_threshold` | small integer | Heat level at which the material ignites ($0$ = non-flammable). | reactions — [04](04-reactions.md) |
| `base_temperature` | small integer | Heat the material emits into the heat field ($0$ = none). | reactions — [04](04-reactions.md) |
| `effects.on_burn` | response + chance | What a burning cell becomes, and the per-tick probability of it (destroy, transform-to-material, or none). | reactions — [04](04-reactions.md) |
| `effects.blast_resistance` | real | Blast strength absorbed per cell; higher is harder to blast through. | detonation — [08](08-detonation.md) |

### Physics states

The physics state is the discriminant that picks one of four movement rules. The set is closed; every material is exactly one of these.

| State | Movement rule (summary) |
|-------|--------------------------|
| **Solid** | Never moves. |
| **Powder** | Falls straight down, else slides diagonally down; piles into heaps. |
| **Liquid** | Falls and slides like powder, else flows sideways; settles into level pools. |
| **Gas** | Intended as the inverse of powder (rises and disperses); the reference leaves it inert — see [Gas](#gas-the-minimal-case). |

### The reference substance set

These are the built-in materials, given as a calibration set of concrete values. A re-implementation may retune any number, but the relationships (sand denser than water, wood lighter than water, void density zero) are what make the example behaviours in this spec hold. Void is material index 0 and means empty space.

| Material | State | Density | Dispersion | Air resist. | Air drift | Ignition | On-burn | Blast resist. |
|----------|-------|--------:|-----------:|------------:|----------:|---------:|---------|--------------:|
| **Void** | gas | 0 | 0 | 0 | 0 | 0 | — | 0.0 |
| **Soil** | powder | 150 | 0 | 12 | 6 | 0 | — | 0.5 |
| **Stone** | solid | 200 | 0 | 0 | 0 | 0 | — | 5.0 |
| **Sand** | powder | 160 | 0 | 8 | 4 | 0 | — | 0.3 |
| **Water** | liquid | 100 | 5 | 16 | 12 | 0 | — | 0.1 |
| **Wood** | solid | 80 | 0 | 0 | 0 | 40 | → Ash @ 0.5% | 1.0 |
| **Ash** | powder | 60 | 0 | 4 | 3 | 0 | — | 0.1 |

A few relationships to read off the table. Sand (160) and soil (150) both out-mass water (100), so they sink through it; wood (80) under-masses water and floats; ash (60) is the lightest mobile material and is the burn product of wood. Lower air-resistance denominators mean a higher skip chance, so lighter substances are floatier: ash ($1/4$) drifts and hangs more than soil ($1/12$). Wood is the only flammable built-in, transforming to ash on burn; the burn mechanism itself is [04](04-reactions.md).

## The swap is the whole engine

A cell never "moves" in the sense of travelling through intermediate positions. The single primitive is the **swap**: exchange the contents of two cells. Falling sand is a sand cell swapping with the void below it; sand sinking through water is a sand cell swapping with the water below it. There is no second buffer and no particle in flight — the grid is single-buffered (see [00](00-architecture.md#the-dual-simulation)), so a swap is the atomic, in-place edit, and the entire cellular automaton is built from nothing but choosing, per cell, which neighbour to swap with. This is the direct descendant of the talk's `SAND.BAS`: one cell, look below, swap if empty.

Each tick the rule for a cell answers one question — *which neighbour, if any, do I swap with this tick?* — and returns either a target cell or "stay". The swap then happens and leaves two consequences:

1. **The exchange.** The two cells' full contents (material, color, damage) trade places.
2. **The wake.** A settled region is skipped to save work ([01](01-world-grid.md)); a swap must therefore re-activate the cells that the vacancy might now let move. The five cells above and beside the **vacated** position are marked dirty, because a vacancy can only be filled from above or the side, never from below.

```mermaid
flowchart LR
  subgraph wake["Cells woken at the vacated position V"]
    direction TB
    AL["above-left"] --- A["above"] --- AR["above-right"]
    L["left"] --- V(("V<br/>vacated")) --- R["right"]
  end
```

The wake set is exactly the five neighbours that could fall or slide into a freshly emptied cell: directly above, the two upper diagonals, and the two horizontal sides. The cell directly below is never woken — nothing falls upward. *How* that wake interacts with dirty rectangles and tile sleep is [01](01-world-grid.md); the rule level only states *which* cells wake.

How many cells run a swap at once, and the guarantee that two simultaneous swaps never touch the same cell, is the subject of [03](03-parallel-scheduling.md). This document describes one cell's decision in isolation, as if the world were single-threaded.

## Movement rules per state

Every state's rule is a search: it proposes candidate target cells in a fixed priority order and swaps into the first one the [density predicate](#displacement-by-density) accepts. The candidates are always neighbours of the source cell, drawn from this small set (recall the Y axis points up, so "down" is decreasing y):

```mermaid
flowchart TD
  DL["down-left"] --- D["down"] --- DR["down-right"]
  L["lateral-left"] --- S(("source")) --- R["lateral-right"]
```

Powder and liquid share the *fall-and-slide* core — down, then the two lower diagonals. Liquid adds a *lateral* tier the powder rule does not have. The contrast in search order is the entire difference between a pile and a pool.

```mermaid
flowchart TD
  start([Cell to update]) --> skip{"air-resistance:<br/>1/N skip this tick?"}
  skip -- yes --> stay([Stay])
  skip -- no --> drift{"air-drift:<br/>1/N sideways this tick?"}
  drift -- yes --> down_d["Try down + drift offset"]
  drift -- no --> down["Try straight down"]
  down_d --> down2{"down blocked?"}
  down --> diag
  down2 -- "no (drift failed)" --> down_s["Try straight down"]
  down2 -- yes --> diag
  down_s --> diag["Try diagonal: preferred side,<br/>then other side"]
  diag --> isliquid{Liquid?}
  isliquid -- "no (powder)" --> stay2([Stay if all blocked])
  isliquid -- yes --> lateral["Try lateral: preferred side,<br/>then other side"]
  lateral --> stay3([Stay if all blocked])
```

The "preferred side" is a per-cell or per-tick coin flip (the *direction-flip*, defined under [Determinism](#determinism-hashing-instead-of-state)) that randomizes the left/right bias so a falling stream does not consistently lean one way.

### Solid

A solid cell never proposes a target; the rule returns "stay" immediately. Stone and wood are the built-in solids. Solids are also the only state another material can never displace, regardless of density (below).

### Powder

A powder cell falls and piles. Its rule, in order:

1. **Air-resistance gate.** If `air_resistance` is set and the air-resistance hash channel lands on $1/N$, the cell skips this tick entirely (it appears to float for a frame). Otherwise continue.
2. **Compute drift.** If `air_drift` is set and the drift hash channel lands on $1/N$, the horizontal drift offset is the direction-flip ($\pm 1$); otherwise it is $0$.
3. **Fall.** Try the cell at (down, plus the drift offset). If drift was non-zero and that diagonal-ish cell is blocked, fall back to straight down.
4. **Slide.** Try the lower diagonal on the preferred side, then the lower diagonal on the other side.
5. If none is acceptable, stay.

The diagonal slide with a randomized side is what turns a falling column into a heap with an angle of repose rather than a single-cell-wide tower. Powders never flow sideways on flat ground — there is no lateral tier — which is exactly why they stack into mounds instead of spreading.

### Liquid

A liquid cell runs the same fall-and-slide core, then, only if every downward option is blocked, spreads sideways:

1. **Air-resistance gate** — as for powder.
2. **Compute drift** — as for powder.
3. **Fall-and-slide** — the identical down → down-diagonals search.
4. **Lateral flow.** If `dispersion` is positive, try the lateral cell on the preferred side, then the lateral cell on the other side. A lateral swap moves the liquid one cell horizontally with no vertical change.
5. If none is acceptable, stay.

The lateral tier is the whole of liquid behaviour: a liquid that cannot fall slides along its own surface until it finds somewhere to fall again, which flattens a heap of water into a level pool. This is the talk's `SANDWAT.BAS` — sand plus a sideways-flow rule. Note that in the reference, `dispersion` acts only as a *gate* (positive enables lateral flow) and the lateral move is a single cell per tick; the flow distance emerges over successive ticks rather than from a per-tick reach. A faithful re-implementation can keep this single-step form, or read `dispersion` as a per-tick horizontal reach — both produce pools; the latter levels them faster.

### Gas — the minimal case

The reference defines gas as a physics state but gives it **no movement rule**: a gas cell always returns "stay." The only built-in gas is void, which is the empty cell and correctly does nothing. So in the reference, gas is inert.

The intended generalization, stated in the talk, is that a gas is "the inverse of sand": it rises instead of falls and disperses instead of piling — the powder rule with the vertical direction negated and a tendency to spread rather than stack. This is the honest negative-space fact for a re-implementation: the slot exists and is wired through the descriptor, but the rising-gas rule is unimplemented in the reference. Building it means writing the mirror of the powder rule; nothing else in the model needs to change.

## Recipe: compute a cell's swap target

This is the single procedure the tile loop defers to when it says "compute the swap target by the material's movement rule" ([03](03-parallel-scheduling.md#recipe-simulating-one-tile)). It takes one world position and returns either a target world position to swap into or "stay put." It is the canonical assembly of the per-state rules, the three hash channels, and the swap test above; the sub-parts it names are defined once in their own sections ([Determinism](#determinism-hashing-instead-of-state) for the hashes, [Displacement by density](#displacement-by-density) for the swap predicate) and are referenced here rather than restated.

The drift and direction-flip the powder and liquid branches compute are handed to one shared *fall-and-slide search*, defined once and reused by both:

> **Fall-and-slide search** — given the source position, its drift offset, and its direction-flip, try these candidate cells in order and return the first that passes the [swap test](#the-swap-test):
> 1. **Down with drift** — the cell one row below, shifted horizontally by the drift offset. (With zero drift this is straight down.)
> 2. **Straight down**, but only if the drift was non-zero and step 1 was blocked — a drifting cell that cannot take its diagonal still tries to fall vertically before sliding.
> 3. **Lower diagonal, flip side** — one row below, one column toward the direction-flip.
> 4. **Lower diagonal, other side** — one row below, one column away from the direction-flip.
>
> If none passes, the search yields nothing.

The full procedure:

1. **Read the cell.** Resolve and read the source cell ([03](03-parallel-scheduling.md#recipe--resolve-one-world-cell)). If it is **void**, it has no material and does not move — return "stay put."
2. **Resolve the material and branch on its physics state.**
   - **Solid** — return "stay put"; a solid never proposes a target.
   - **Gas** — return "stay put"; the rising-gas rule is unimplemented in the reference ([Gas](#gas-the-minimal-case)).
   - **Powder** — go to step 3.
   - **Liquid** — go to step 4.
3. **Powder.** In order:
   1. **Air-resistance gate.** If the material's `air_resistance` is positive, draw the hash on the **air-resistance channel** keyed by $(\text{seed}, \text{tick}, x, y)$; if it is a multiple of `air_resistance`, this is the $1/N$ skip event, so return "stay put." Otherwise continue.
   2. **Direction-flip.** Draw the per-cell **direction-flip** hash, keyed by $(\text{seed}, \text{tick}, x, y)$; its low bit selects $-1$ (one side) or $+1$ (the other). The flip is drawn per cell so neighbouring grains can lean opposite ways and the pile heaps naturally ([Determinism](#determinism-hashing-instead-of-state)).
   3. **Air-drift gate.** If the material's `air_drift` is positive, draw the hash on the **air-drift channel** keyed by $(\text{seed}, \text{tick}, x, y)$; if it is a multiple of `air_drift`, the horizontal drift offset equals the direction-flip. Otherwise the drift offset is $0$.
   4. **Fall-and-slide search** with that drift and flip. Return its result — a target if any candidate passed, otherwise "stay put."
4. **Liquid.** In order:
   1. **Air-resistance gate** — as in step 3.1, keyed by $(\text{seed}, \text{tick}, x, y)$ on the air-resistance channel.
   2. **Direction-flip — drawn once per tick for the whole pass.** Draw the direction-flip hash keyed by $(\text{seed}, \text{tick}, 0, 0)$ — the coordinates zeroed, so every liquid cell this tick reads the **same** flip. A liquid sheet shares one lean and flows coherently rather than each cell fighting its neighbour ([Determinism](#determinism-hashing-instead-of-state)).
   3. **Air-drift gate** — as in step 3.3, keyed by $(\text{seed}, \text{tick}, x, y)$ on the air-drift channel.
   4. **Fall-and-slide search** with that drift and flip. If it yields a target, return it.
   5. **Lateral flow.** Only if nothing below was open and the material's `dispersion` is positive: try the cell one column toward the direction-flip, then the cell one column away from it — both on the source's own row, no vertical change. Return the first that passes the swap test, otherwise "stay put."

### The swap test

This is the predicate the fall-and-slide search and the lateral search apply to each candidate — "can the source swap into this destination cell?" It is the [density predicate](#displacement-by-density) read as a procedure against one resolved target:

1. **Resolve the target cell** ([03](03-parallel-scheduling.md#recipe--resolve-one-world-cell)). If it lies in a **non-resident** chunk, the read fails and the target is **impassable** — treated as a wall, so material piles against a non-resident seam exactly as against solid stone.
2. If the target is **void**, it is **open** — anything moves into empty space.
3. If the target holds a **powder**, it is **never** displaced — powders stack rather than being pushed aside.
4. Otherwise the target is displaceable only if it is **non-solid** and the source's density is **strictly greater** than the target's. This is the same strict denser-than test the [density predicate](#displacement-by-density) states; the void and powder cases above are the procedural form of its first clauses.

## Displacement by density

The search above asks, for each candidate, *can the source swap into this destination?* That predicate is where density lives, and it is what lets sand sink through water while refusing to sink through stone. Let the source material have density $\rho_s$ and the destination cell hold material with state $\sigma_d$ and density $\rho_d$. The destination is swappable when:

$$\text{void}(d) \;\lor\; \big(\sigma_d \neq \text{powder} \;\land\; \sigma_d \neq \text{solid} \;\land\; \rho_s > \rho_d\big)$$

Read as a short decision list, in order:

1. If the destination chunk is not resident, it is **not** swappable (treated as a wall; residency is [01](01-world-grid.md)).
2. If the destination is **void**, it is always swappable — anything moves into empty space.
3. If the destination is a **powder**, it is **never** swappable — powders stack on each other rather than being pushed aside, which is what gives piles a solid surface.
4. If the destination is **solid**, it is never swappable.
5. Otherwise (destination is a liquid or a non-void gas), it is swappable only if the source is **strictly denser**: $\rho_s > \rho_d$.

The strict inequality matters: two cells of equal density never displace each other, so a body of water does not churn against itself. Because void has density $0$, the denser-than test is subsumed by the void case — everything is denser than nothing. This one predicate produces the whole stratification: sand ($160$) sinks through water ($100$); were a denser-than-water oil and a lighter oil both present, water would sink under the heavier and float on the lighter, layering by density without any layering code.

## Determinism: hashing instead of state

Every random choice in the rules is a **stateless integer hash** of $(\text{seed}, \text{tick}, x, y)$, never a stored RNG. A cell deciding whether to skip, drift, or lean left re-derives its coin flips from its own coordinates and the current tick; nothing is carried between cells or between ticks.

$$h \;=\; \text{mix}\big(\,\text{seed} \;\oplus\; \text{rot}(\text{tick}) \;\oplus\; \text{rot}(x) \;\oplus\; \text{rot}(y)\,\big)$$

The three independent decisions draw from **separate channels**, so they do not correlate. A channel is obtained by mixing a distinct large constant into the seed before hashing, giving each decision its own stream over the same coordinates:

- **air-resistance** — the $1/N$ skip-this-tick flip.
- **air-drift** — the $1/N$ sideways-step flip.
- **direction-flip** — the left/right bias for diagonals and lateral flow.

A $1/N$ event is just "the hash is a multiple of $N$," so a larger $N$ in the descriptor is a rarer event (a higher denominator is *less* floaty / *less* drifty).

The direction-flip has a deliberate difference between the two mobile states:

- **Powder flips per cell:** the flip hashes the full $(\text{seed}, \text{tick}, x, y)$, so neighbouring grains can lean opposite ways. Piles want this — a uniform lean would make every grain slide the same direction and produce a slanted, unnatural heap.
- **Liquid flips uniformly per tick:** the flip hashes $(\text{seed}, \text{tick})$ with the coordinates zeroed, so every liquid cell in the tick prefers the *same* side. A pool wants this — a shared bias makes the surface flow coherently in one direction this tick instead of each cell fighting its neighbour, which is what reads as smooth flow rather than boiling.

Two reasons to hash rather than keep state:

- **Reproducibility.** The same seed replays the same world, because every decision is a pure function of position and tick.
- **Lock-free parallelism.** With no shared RNG, two cells (or two tiles) updated at the same time never contend for a generator; each computes its own flips independently. This is what makes the parallel scheduling in [03](03-parallel-scheduling.md) sound — the full parallel-safety argument lives there.

## The within-region scan

Within one tile's active region the cells are visited bottom-to-top, and **each row's horizontal direction alternates** — some rows are scanned left-to-right, others right-to-left, chosen by a hash of $(\text{tick}, \text{row})$. A fixed scan direction biases the result: if every row always resolved left-to-right, a cell's left neighbour would always have already moved this tick while its right neighbour had not, and materials would creep consistently in one direction. Alternating the direction per row, pseudo-randomly per tick, cancels that bias over time. This is noted here because it is part of the per-cell rule's fairness; the tile structure, the phase ordering, and the grid jitter that the scan runs inside are all [03](03-parallel-scheduling.md).

## On the ballistic particle layer

Every motion in this model is a **swap between adjacent cells**. There is no off-grid particle layer: no free pixel carrying a velocity vector, no gravity integration of an airborne pixel, no reintegrate-on-contact step. A liquid does not splash — it flows by lateral swaps and settles into a pool.

A ballistic particle layer is the natural extension, and the original *Noita* design includes one: a fast-moving liquid cell is lifted out of the grid into a separate **velocity-plus-gravity simulation**, arcs through the air, and is reintegrated on first contact, producing splashes and spray. It is a *distinct* layer running alongside the swap-based CA, not a change to the swap rules — so adding it is net-new work rather than a tweak to the rules above. Body-driven displacement, the clear-then-blit relocation a moving body uses to shove world pixels aside, is a separate mechanism and lives in [06](06-body-feedback.md); it is not a particle layer.

## Side notes / observations / complaints

- **`dispersion` is under-used in the reference.** The descriptor advertises it as "horizontal spread per tick," but the liquid rule only tests `dispersion > 0` and then takes a single lateral step; the magnitude (water's $5$) is never read as a reach. The field is a boolean wearing an integer's clothes. I documented the actual behaviour and flagged the faithful-vs-faster choice, but a re-implementer reading only the field comment would build the wrong thing — worth a one-line code comment in the reference.
- **The `SOLID`, `FALLING`, `BURNING`, `WET` cell flags are largely vestigial to the CA rules.** `compute_swap` reads neither the cell flags nor the cell color; it dispatches purely on the material's physics state and density. `FALLING` is never set or read by the movement code, and `BURNING`/`WET` are explicitly marked "reserved for future use" in the cell definition. The movement model is genuinely stateless per cell — all "momentum" is re-derived from position each tick — which is cleaner than the flag set suggests. I described the rule as stateless because that is what the code does, but the flag comments imply a momentum model that is not there.
- **Gas being a live descriptor state with a dead rule** is the clearest negative-space item; void being classified as a gas (rather than its own thing) is harmless but slightly surprising, since the density-0 void case is what actually carries void's behaviour, not its gas state.
- **Equal-density behaviour is implicit.** The strict `>` means same-density liquids never swap, which I called out, but this also means two *different* liquids of equal density will sit in a hard layer and never mix — probably intended, but it is a consequence of one comparison operator and a re-implementer should know it is load-bearing.
- I did not invent numeric constants for the hash mixing values or channel seeds; they are arbitrary large odd constants and carry no meaning beyond decorrelation, so I described their role rather than transcribing them, per the framework-agnostic register.
