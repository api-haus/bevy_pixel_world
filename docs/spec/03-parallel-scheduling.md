# 03 — Parallel scheduling

This document explains how the cellular automaton is run on many threads without corrupting its grid. The cellular-automata rules themselves — the swap operation, the per-state movement, the wake-neighbour logic — belong to [02](02-cellular-automata.md); the dirty rectangles and the sleep/wake cooldown belong to [01](01-world-grid.md). Here the subject is only the scheduling layer that sits between them: which tiles run together, why that is safe, and how the work for one tick is dispatched.

The spatial hierarchy (world, chunk, tile, cell) and the reference constants are defined in [00](00-architecture.md#spatial-hierarchy); this document assumes them. The unit of scheduling is the **tile** (32×32 px); the unit of residency is the **chunk** (512×512 px). Keeping those two roles distinct lets scheduling be finer-grained than residency: the unit that sleeps and runs in parallel can be far smaller than the unit that pages in and out.

## The single-buffer constraint

The grid is a single in-place buffer. A cell exists in exactly one place; there is no second buffer to write the next state into and swap at end of tick. The cellular-automata update therefore *mutates the grid where it stands* — a falling-sand swap exchanges the contents of two cells in the one and only buffer.

This is a deliberate design choice, not an oversight (the talk's Q&A defends it explicitly): a double-buffered automaton would have to copy or reconcile two full grids per tick, and the falling-sand rules are naturally expressed as in-place displacements rather than as a pure function from old grid to new grid. The cost of that choice is the entire subject of this document. With one buffer, two threads that write overlapping cells race: their reads and writes interleave, one thread's swap clobbers the other's, and the grid is left in a state no sequential execution could produce. The talk's phrasing is that "all hell breaks loose and everything is destroyed."

So the problem this document solves is stated independently of its solution:

> Run the single-buffer cellular-automata tick on a thread pool such that no two threads ever read-modify-write the same cell, while still allowing a cell's update to displace it across a tile or chunk boundary.

The criteria a solution must meet:

- **Disjointness.** The sets of cells that any two concurrently-running work items may touch are disjoint.
- **Boundary-crossing.** A single work item may still move a cell across a tile or chunk seam, because materials must flow freely across those internal lines.
- **Coverage.** Across the whole tick every dirty cell is visited exactly once.
- **Determinism.** The result does not depend on thread scheduling order (this rests on the hash-based randomness of [00](00-architecture.md#determinism-and-time), not on the parallel layer itself).

## Tiles as the scheduling unit

The dirty-tracking grid of tiles ([01](01-world-grid.md)) is reused as the scheduling grid. Each tile is one potential work item: a region of at most 32×32 cells whose live sub-rectangle (its dirty bounds) one thread processes start to finish. Tiles are coarse enough that the per-item dispatch overhead is negligible against the work inside, and fine enough that an idle, settled region contributes no work items at all.

The tiles are partitioned into **four phases**, labelled A, B, C, and D, by the parity of their tile coordinates. Phases run **sequentially**, separated by a barrier; the tiles **within one phase** run **concurrently** on the thread pool. Four sequential rounds, each an internally-parallel batch, cover every tile once.

### Phase assignment

A tile at integer tile-coordinate $(t_x, t_y)$ is assigned to a phase by the parity pair $(t_x \bmod 2,\ t_y \bmod 2)$, taken as a Euclidean remainder so negative tile coordinates map correctly:

$$\operatorname{phase}(t_x, t_y) \;=\; \big(\,t_x \bmod 2,\ \ t_y \bmod 2\,\big)$$

The four parity pairs name the four phases. The reference labels them so that, with the Y axis pointing up ([00](00-architecture.md#conventions)), each phase is one corner of the repeating 2×2 block:

| Phase | $(t_x \bmod 2,\ t_y \bmod 2)$ | Corner of the 2×2 block |
|-------|-------------------------------|-------------------------|
| **A** | $(0, 1)$ | top-left |
| **B** | $(1, 1)$ | top-right |
| **C** | $(0, 0)$ | bottom-left |
| **D** | $(1, 0)$ | bottom-right |

The labels are arbitrary; only the partition matters. What matters is that the four parity classes tile the plane so that two tiles of the same class are never neighbours.

### The 2×2 checkerboard lattice

Laying the phase labels out on the tile grid produces a repeating 2×2 pattern. Every tile of a given phase is surrounded on all eight sides (orthogonal and diagonal) by tiles of the *other three* phases:

```text
  t_y
   ↑
 2 │  C   D   C   D   C   D
 1 │  A   B   A   B   A   B
 0 │  C   D   C   D   C   D
-1 │  A   B   A   B   A   B
   └────────────────────────→ t_x
      0   1   2   3   4   5
```

Reading any single phase out of that lattice — say all the A tiles — gives a sub-grid spaced two tiles apart in both axes. No two A tiles share an edge or a corner; the same holds for B, C, and D. That spacing is the whole safety argument, made precise in the next section.

## The safety invariant

Two facts combine to guarantee disjointness:

1. **Same-phase tiles are never adjacent.** By the 2×2 lattice above, the nearest other tile of the same phase is two tiles away along each axis. Between any two same-phase tiles there is always at least one full tile of a different phase, on every side, including the diagonals.
2. **Each tile's work stays within a bounded margin of its border.** Processing tile $T$ may touch cells a little outside $T$ — a swap exchanges a boundary cell with a neighbour just across the edge, and waking neighbours reaches one cell further — but it never disturbs a cell beyond a fixed *margin* around $T$.

The margin the checkerboard can absorb — the **safe-travel margin** — is exactly half a scheduling cell, here **half a tile**. One full idle tile — a gap of $S = 32$ cells — separates two same-phase tiles, and that gap is shared by the reach of *both* of them, which meet in its middle. For the two written regions to stay disjoint, each may extend at most halfway across it:

$$2\,m \;\le\; S \quad\Longrightarrow\quad m_{\max} \;=\; \tfrac{S}{2} \;=\; 16 \text{ cells } (16\text{ px}).$$

So every tile is free to disturb cells up to **half a tile past its own edge** and is still guaranteed never to touch a cell that a concurrent same-phase tile touches — the concurrent work items are disjoint by construction, with no locking. The falling-sand rules ([02](02-cellular-automata.md)) move a cell by a single step, spending just one cell of that sixteen-cell budget; the same half-tile margin is what would also keep a faster-falling material or a multi-cell particle hop thread-safe, as long as nothing travels more than half a tile in a single tick.

A single round in pictures — phase **A** is dispatched, every A tile runs on its own thread, and the shading shows why they cannot collide:

```text
       ┌─────┬─────┬─────┬─────┐
       │▓ A ▓│  B  │▓ A ▓│  B  │     ▓  written this round (phase A)
       ├─────┼─────┼─────┼─────┤     ·  written in rounds 2–4 (then B, C, D)
       │  C  │  D  │  C  │  D  │
       ├─────┼─────┼─────┼─────┤     Every A tile sits in a pocket of B/C/D
       │▓ A ▓│  B  │▓ A ▓│  B  │     tiles. Each may disturb cells up to half a
       ├─────┼─────┼─────┼─────┤     tile (16) past its edge; the idle tile is
       │  C  │  D  │  C  │  D  │     32 wide, so the two margins meet in its
       └─────┴─────┴─────┴─────┘     middle and never overlap.  (Sand moves 1.)
```

The four rounds — A, then B, then C, then D — together cover every tile, with a barrier between each (the dispatch is laid out in [The frame's dispatch](#the-frames-dispatch)).

### The scheduling-cell size is a tuning knob

Nothing in the argument depends on the cell being 32 px. The same checkerboard holds for any scheduling-cell size $L$: same-phase cells stay two apart, and the safe-travel margin is always

$$m_{\max} = \tfrac{L}{2}.$$

This makes $L$ a tuning knob with one trade-off. A smaller cell tracks and skips settled regions at a finer grain — less wasted work over a near-static world — but yields a smaller margin, tolerating only smaller per-tick moves. A larger cell gives a more generous margin — room for fast-falling material or multi-cell particle hops in a single tick — at the cost of coarser dirty-tracking. The only hard constraint is that the largest single-tick displacement stay within $L/2$; the falling-sand move of one cell sits far inside that bound at any practical $L$.

## Cross-chunk access

A tile near a chunk edge needs to read and write cells that physically live in a *neighbouring* chunk, because a cell on a chunk's boundary can swap with a cell just across that boundary. The grid storage is per-chunk, so something must let one work item reach across the seam. A **unified view** over the resident chunks supplies this: it presents all resident chunks as one continuous world-cell coordinate space, resolving any world position to the chunk and cell that hold it. A work item works purely in world coordinates and never names a chunk; every cell touch goes through the view.

The rest of this section is the explicit procedure the view performs — first how it is assembled for the tick, then the recipe for resolving one world cell, then the recipe for swapping two cells that may straddle a chunk boundary.

### The per-tick resident snapshot

Before any tile runs, the loop gathers a reference to every resident, simulatable chunk into the view in a single pass, keyed by chunk position. Which chunks are resident — the paging in and out of the residency window — was decided earlier, in the pre-simulation phase of the frame ([00](00-architecture.md#the-master-frame-loop), [01](01-world-grid.md#the-residency-window-and-the-chunk-pool)). That decision does **not** change during the simulation pass: the resident set is frozen for the whole tick. The view borrows the chunks for the duration of the tick and owns nothing; it is an associative map from chunk position to a mutable handle on that chunk, and it resolves a position to its chunk by an ordinary associative lookup. When the tick ends the view is discarded and the borrows are released.

Because the set is frozen, a world position either lands in a resident chunk for the entire tick or in no chunk for the entire tick — the second outcome cannot appear or disappear mid-pass, which is what makes the non-resident-is-wall rule below stable.

### Recipe — resolve one world cell

To read (or obtain a mutable handle to) the cell at a world position $(p_x, p_y)$:

1. **Decompose** $(p_x, p_y)$ into a chunk position and a local position by floored division and modulo against the chunk size $C$. The exact formulas are [00](00-architecture.md#conventions); floored division (round toward $-\infty$) is required so that negative world coordinates map correctly — world $x = -1$ resolves to chunk $-1$ at local $C-1$, not chunk $0$ at local $-1$.
2. **Look up** the chunk position in the view's associative map.
3. **If absent**, the cell lies in a non-resident chunk. Treat it as an impassable wall: it cannot be read, written, or moved into ([02](02-cellular-automata.md#displacement-by-density)). This is the effective edge of the simulated world — material accumulates against a non-resident seam exactly as it would against solid stone.
4. **If present**, index the chunk's row-major cell buffer at the local position. The linear index is $i = \text{local}_y \cdot W + \text{local}_x$ for a buffer of width $W$ ([00](00-architecture.md#conventions) for the index formula; [10](10-data-model.md#the-2d-surface-cell-buffer) for the buffer itself). The read variant returns the cell's contents; the mutable variant returns a handle through which the cell may be overwritten.

The two outcomes of the lookup:

| Lookup result | Meaning | What the caller may do |
|---------------|---------|------------------------|
| Chunk present in the view | The cell is in a resident chunk | Read it, write it, swap it, or move into it |
| Chunk absent from the view | The cell is in a non-resident chunk | Nothing — treat as an impassable wall; the read fails and the cell is never written |

### Recipe — swap two cells across a boundary

A swap exchanges the contents of two world cells, the source and its chosen target. The two endpoints may resolve to the same chunk or to two different chunks, and the procedure forks on that:

1. **Decompose both endpoints** into (chunk position, local position) by the resolve recipe above.
2. **Same chunk** — if both endpoints resolve to the *same* chunk position: take one mutable handle to that chunk and exchange the two cells' contents directly within its single buffer.
3. **Different chunks** — if they resolve to *different* chunk positions: take disjoint mutable handles to **both** chunks at once and exchange the cells across the two buffers. The precondition for taking two handles simultaneously is that the two chunk positions are distinct, which the same-chunk branch above has already separated out.
4. **Why this is sound.** Both branches hand out unchecked, lock-free mutable access — one handle, or two at once — with no runtime ownership check. The soundness rests entirely on the checkerboard disjointness invariant ([the safety invariant](#the-safety-invariant)): two concurrently-running same-phase tiles can never resolve to the same cell, so no two handles taken by different threads ever overlap, and the two handles taken by *one* thread point at distinct chunks by construction. The view *depends* on this invariant; it does not enforce it. If same-phase tiles were ever adjacent, or a move could reach more than one cell, this unchecked mutation would become a data race.
5. **Mark collision-dirty.** Whenever a cell's contents change, mark its tile collision-dirty, and — when the changed cell sits on a tile edge — mark the adjacent tile(s) too, because collision meshes sample a one-pixel border from their neighbours ([01](01-world-grid.md#per-tile-collision-dirty-flag), [05](05-pixel-to-body.md#the-collision-dirty-trigger)). Both cells of a swap are checked, since either side's material may carry collision.

The contract the whole view rests on, stated once:

> **disjoint tiles ⇒ disjoint cell regions ⇒ safe concurrent mutation.**

The view is also reused outside simulation, for painting / blit operations that write cells across chunk boundaries; those use the identical phase machinery, the identical resolve recipe, and the identical reason for soundness.

## Per-tick grid jitter

If the tile lattice always sat at the same world positions, the tile seams — the lines where one work item's region meets the next — would fall on the same cells every tick. Small asymmetries in how a boundary is processed would then accumulate at those fixed lines and become visible as faint regular streaks or stalls in flowing material. To prevent this, the **whole tile lattice is shifted by a per-tick offset** so the seams land on different world cells each tick and no artifact can build up at any fixed line.

The offset is derived from the tick number by the same integer hash used for the automaton's randomness ([00](00-architecture.md#determinism-and-time)), so it is reproducible from the tick alone and needs no stored state. Each axis is offset independently. The offset on each axis lies in the half-open range

$$j_x,\, j_y \;\in\; \big[\,0,\ \lfloor S \cdot f \rfloor\,\big)$$

where $S$ is the tile size (32 px) and $f$ is a jitter factor in $[0,1]$ that scales how far the lattice may slide; with $f = 1$ the lattice can shift by anything up to a full tile, and with $f = 0$ jitter is disabled and the offset is $(0,0)$.

### A jittered tile overlaps one to four base tiles

The dirty rectangles ([01](01-world-grid.md)) are still tracked against the **un-jittered base tiles** — the fixed 32-aligned grid. Jitter shifts only the *scheduling* lattice, not the dirty-tracking lattice. A single jittered tile, displaced by $(j_x, j_y)$, therefore overlaps between one and four of the base tiles:

| Base tiles overlapped | When |
|-----------------------|------|
| 1 — the aligned tile only | $j_x = 0$ and $j_y = 0$ |
| 2 — aligned + the one to its right | $j_x > 0$, $j_y = 0$ |
| 2 — aligned + the one above | $j_x = 0$, $j_y > 0$ |
| 4 — a 2×2 block | $j_x > 0$ and $j_y > 0$ |

Two reconciliations follow from this overlap, and they point in opposite directions:

- **For iteration:** a jittered tile gathers the dirty bounds of every base tile it overlaps, transforms each into the jittered tile's local frame, and **unions** them into one bounding box. The thread then walks only that combined live rectangle, so it processes exactly the dirty cells that fall under its shifted region.
- **For dirtying:** when a swap wakes cells for next tick ([01](01-world-grid.md)), the wake is recorded against the **base-tile coordinates**, not the jittered ones. Dirty state lives on the fixed grid even though this tick iterated on the shifted grid, so the dirty rectangles remain stable from tick to tick while the seam that processes them moves.

The jitter must not break the safety invariant, and it does not: the *entire* lattice shifts by the same $(j_x, j_y)$, so the phase partition is rigid — every tile keeps its phase and its two-tile spacing from same-phase neighbours. Jitter slides the checkerboard bodily; it never deforms it.

## The frame's dispatch

One simulation tick gathers its work and then runs the four phases in order. The same four-phase machinery drives both the physics pass every tick and the burning pass on its slower cadence ([04](04-reactions.md)); the heat pass runs on the downsampled field and needs no checkerboard at all ([04](04-reactions.md)).

The ordered flow for the physics pass:

1. **Compute the tick's jitter** $(j_x, j_y)$ from the tick number, once for the whole tick.
2. **Gather the active tiles.** Intersect the dirty tiles ([01](01-world-grid.md)) with the resident window and bucket each into its phase by $\operatorname{phase}(t_x, t_y)$. The result is four lists of tile coordinates, one per phase.
3. **Build the unified view** over the resident chunks so tiles can reach across chunk seams.
4. **For each of the four phases, in the tick's permuted order** ([Phase order is permuted per tick](#phase-order-is-permuted-per-tick-the-tile-border-empty-line-artifact)):
   1. Dispatch that phase's tile list to the thread pool; each tile is one parallel work item.
   2. Each work item ticks its base tile's dirty-rect cooldown ([01](01-world-grid.md)), unions the overlapped base tiles' dirty bounds into its iteration rectangle, walks those cells applying the swap rule ([02](02-cellular-automata.md)), and records waking cells against base-tile coordinates. This inner loop is spelled out step by step in [Recipe: simulating one tile](#recipe-simulating-one-tile).
   3. **Wait at the barrier** until every work item in the phase has finished before starting the next phase.
5. **Run the slower passes** when their cadence divides the tick: the burning pass reuses the same four phase-lists and the same barriered four-round dispatch; the heat pass runs sequentially over the downsampled field.
6. **Flush** the accumulated dirty-chunk set so the renderer knows which chunks changed ([09](09-rendering.md)).

```mermaid
flowchart TD
  J["Compute per-tick jitter (j_x, j_y)"]
  G["Gather active tiles:<br/>dirty tiles ∩ resident window,<br/>bucketed into phases A/B/C/D"]
  V["Build unified cross-chunk view"]
  J --> G --> V

  V --> PA
  subgraph PA["Phase A"]
    A1["A tiles → thread pool (parallel)"]
  end
  subgraph PB["Phase B"]
    B1["B tiles → thread pool (parallel)"]
  end
  subgraph PC["Phase C"]
    C1["C tiles → thread pool (parallel)"]
  end
  subgraph PD["Phase D"]
    D1["D tiles → thread pool (parallel)"]
  end

  PA -- barrier --> PB
  PB -- barrier --> PC
  PC -- barrier --> PD

  PD --> S["Slower passes (same machinery):<br/>burning reuses A/B/C/D dispatch;<br/>heat runs sequentially"]
  S --> F["Flush dirty chunks for upload"]
```

Each barrier is the point at which the single-buffer guarantee is renewed: phase B may freely touch cells next to phase A's tiles only because phase A has fully finished and no thread is mid-write there. The four rounds, each internally parallel and externally serialized by a barrier, are the complete answer to the single-buffer constraint stated at the top.

The four rounds run in a **per-tick permuted order**, not a fixed A→B→C→D, for the reason given in the next section; the barrier and the disjointness argument hold under any order, since the four phases touch disjoint cells regardless of which runs first.

## Phase order is permuted per tick (the tile-border empty-line artifact)

A field of continuously falling sand under a fixed phase order grows a thin near-empty horizontal line locked to a tile border, on every other internal seam — the parity-selected ones. The artifact is the row at the top of the lower tile across a seam: with Y up, the row `y` where `y % S == S - 1` (and the row just below the boundary). The tile-border gate (`crates/game/tests/pixel_world/tile_border_gate.rs`) measures it as the count of anomalously-empty horizontal lines per frame, normalised to the chunk's internal seam count.

The cause is the interaction of the fixed phase order with the bottom-to-top within-tile scan. A grain in a seam row crosses the seam in one pass, but whether that row ends the tick full or empty depends on which of the two tiles adjacent to the seam was processed first; the two tiles straddling a seam are different phases, so a fixed order gives one side a constant processing-order advantage every tick, leaving the disadvantaged seam row depleted every tick. Because the order is fixed, the depletion locks onto the same parity-selected seams rather than averaging out.

The mitigation is to dispatch the four phases in a deterministic per-`(seed, tick)` permutation (`hash::phase_order`, a Fisher-Yates over `[0, 1, 2, 3]` drawn from a decorrelated hash channel; applied in both `parallel_simulate` and `parallel_burning`). No single tile parity then leads every tick, so the processing-order bias no longer falls on the same seam and the line de-correlates from the tile borders. On the gate this roughly halves the score (a 256-wide region drops from ~40% to ~16%). The permutation is a pure function of `(seed, tick)` — never of the rayon thread partition — so the simulation stays reproducible and the parallel result is unchanged: every thread within a phase still operates on disjoint tiles, so the order is free for movement correctness and constrained only to be deterministic.

The permutation is a mitigation, not a cure: it spreads the residual emptiness off the seams rather than filling it, so the gate stays non-zero. The full cure is a global-swap architecture — each grain proposes one move and a single conflict-resolution pass commits the moves — which removes the per-tile processing-order dependence entirely; that is a larger change and is not in this cut.

## Recipe: simulating one tile

This is the inner loop of step 4.1 above, as the implementor would write it. The work item is handed exactly two things: one tile coordinate $(t_x, t_y)$, and a shared reference to the unified view ([Cross-chunk access](#cross-chunk-access)). It works purely in world coordinates and never names a chunk — every cell it touches goes through the resolve recipe ([resolve one world cell](#recipe--resolve-one-world-cell)), so the resident-set-is-frozen and non-resident-is-wall facts hold automatically for every read and every write below. The resident set was frozen before any tile ran, and stays frozen through this whole procedure.

1. **Advance the dirty-rectangle cooldown** of the work item's own base tile. This is the once-per-tick tick of the tile's two-frame dirty-rect state machine: it merges the box accumulated last tick into the box to simulate this tick and decrements the cooldown, putting the tile to sleep if it has been quiet long enough ([01](01-world-grid.md#the-dirty-rectangle)). It is done first, before reading any bounds, so the box this pass iterates is the settled one.
2. **Compute the jittered base.** The work item's tile origin in world coordinates is $(t_x \cdot S,\ t_y \cdot S)$ shifted by the tick's jitter $(j_x, j_y)$ ([Per-tick grid jitter](#per-tick-grid-jitter)). Every local cell offset in the iteration below is added to this jittered base to get a world position.
3. **Union the dirty bounds** of the one-to-four base tiles this jittered tile overlaps ([A jittered tile overlaps one to four base tiles](#a-jittered-tile-overlaps-one-to-four-base-tiles)) into a single iteration rectangle, expressed in the jittered tile's local frame. **Bail if the union is empty** — that means every overlapped base tile is asleep, so this work item has nothing to do and returns immediately.
4. **Iterate the rectangle's cells bottom-to-top**, one row at a time, in the row-alternating scan order ([02](02-cellular-automata.md#the-within-region-scan)): each row is walked left-to-right or right-to-left according to a hash of the tick and the row's world $y$, which cancels directional bias over time. For each cell, with world position $(p_x, p_y)$ formed from the jittered base plus the local offset:
   1. **Resolve and read** the cell through the resolve recipe ([resolve one world cell](#recipe--resolve-one-world-cell)). If the cell is in a non-resident chunk the read fails and the cell is skipped.
   2. **Skip void.** An empty cell has no material and no movement rule; move on.
   3. **Resolve its material** and **compute the swap target** by that material's movement rule ([02](02-cellular-automata.md#recipe-compute-a-cells-swap-target)). The movement rule itself resolves and tests candidate neighbour cells through the same resolve recipe and the density predicate ([02](02-cellular-automata.md#displacement-by-density)) — and because a candidate that resolves to a non-resident chunk fails that predicate, material piles up against a non-resident seam just as against solid stone. The rule returns either a target world position or "stay put."
   4. **If a target is returned, swap** the source cell with the target through the swap recipe ([swap two cells across a boundary](#recipe--swap-two-cells-across-a-boundary)), which transparently handles the same-chunk and the two-chunk cases.
5. **Record the effects of each successful swap**, into accumulators local to this work item:
   1. **Add the touched chunks** (one position for a same-chunk swap, two for a cross-chunk swap) to the work item's local dirty-chunk set, which feeds the renderer's upload set ([09](09-rendering.md#dirty-region-upload)).
   2. **Record both endpoints** — the vacated source cell and the filled target cell — so their dirty rectangles are re-expanded for next tick.
   3. **Wake the five neighbours of the vacated cell** — the cell above, above-left, above-right, left, and right — so each re-simulates next tick, since the now-empty cell may let any of them fall or slide into it. All of these wakes, and the two endpoints, are recorded against the **un-jittered base-tile coordinates**, not the jittered ones, so dirty state stays on the fixed grid even though this pass iterated on the shifted grid ([A jittered tile overlaps one to four base tiles](#a-jittered-tile-overlaps-one-to-four-base-tiles)).
6. **Flush** the work item's local accumulators when the tile is done: fold the local dirty-chunk set into the tick's shared dirty-chunk set, and apply the recorded cell wakes to the relevant tiles' dirty rectangles (expanding each, which also propagates across tile edges within a chunk, [01](01-world-grid.md#marking-a-cell-dirty-across-tile-boundaries)). The local accumulators exist so that the hot inner loop touches no shared state; the single flush at the end is the only contention point.
7. **Stop at the phase barrier.** The work item returns, and the dispatch ([the frame's dispatch](#the-frames-dispatch)) holds the barrier until every work item of this phase has returned before the next phase begins — which is what lets the next phase safely touch cells bordering this one.

```mermaid
flowchart TD
  T["Tile (t_x, t_y) + shared view"]
  CD["Advance own base tile's<br/>dirty-rect cooldown"]
  JB["Compute jittered base<br/>(t·S + jitter)"]
  U["Union overlapped base tiles'<br/>dirty bounds → iteration rect"]
  E{"Rect empty?"}
  ASLEEP["Tile asleep → return"]
  T --> CD --> JB --> U --> E
  E -- yes --> ASLEEP
  E -- no --> SCAN

  subgraph SCAN["For each cell, bottom-to-top, row-alternating"]
    direction TD
    R["Resolve + read cell (recipe)"]
    VOID{"Void?"}
    MAT["Resolve material;<br/>movement rule computes target<br/>(resolves + density-tests neighbours)"]
    TGT{"Target<br/>returned?"}
    SWAP["Swap source ↔ target (recipe):<br/>same-chunk or two-chunk path"]
    REC["Record effects:<br/>touched chunks, both endpoints,<br/>wake 5 neighbours of vacated cell<br/>(against base-tile coords)"]
    R --> VOID
    VOID -- yes --> NEXT["next cell"]
    VOID -- no --> MAT --> TGT
    TGT -- no --> NEXT
    TGT -- yes --> SWAP --> REC --> NEXT
  end

  SCAN --> FL["Flush local accumulators:<br/>fold dirty chunks into shared set,<br/>re-expand dirty rectangles"]
  FL --> B["Return → phase barrier"]
```

## Side notes / observations / complaints

- **Phase-label divergence from the talk and from the doc comment.** The code's `Phase` enum maps the parity pairs as A=(0,1), B=(1,1), C=(0,0), D=(1,0) — i.e. A/B are the top row, C/D the bottom row of the 2×2 block under Y-up. The module's own ASCII art in `blitter.rs` draws A/B on top and C/D on bottom, which is consistent. I followed the enum. The labels are cosmetic (only the partition is load-bearing), but a reimplementer copying the talk's "white ones first" ordering should know the reference's A→B→C→D order is not the talk's and carries no meaning beyond "all four, each once."

- **The talk conflates two units the reference splits.** The single biggest translation hazard in this document: the talk says "64×64 chunks" and uses that one grid for residency, dirty rects, *and* threading, so its "32-pixel safe travel" is half-a-chunk. The reference has a 512-px residency chunk and a separate 32-px scheduling tile, so its gap is one tile and its real travel bound is one cell. Anyone reading the talk and the reference side by side will trip on the doubled meaning of "32" (half-chunk-radius in the talk vs. full-tile-size in the reference) unless it is called out, which I did in the safety section.

- **The cross-chunk view's soundness is entirely external.** The view (`Canvas` in the reference) hands out unchecked aliasing mutable access and is annotated unsafe; nothing in the type stops two threads from requesting the same cell. Its correctness is a *whole-system* property that lives in the scheduler, not the view. I described it as a contract the view depends on rather than enforces, because a reimplementer who puts the safety in the view (e.g. per-cell locks) would defeat the entire point — the checkerboard exists precisely so the hot path needs no checks.

- **Jitter has an asymmetry worth flagging.** The overlap table is one-sided: a positive offset only ever pulls in the base tile to the *right* / *above*, never left/below, because the jittered tile's origin moves in $+x/+y$ and its far edge crosses into the next base tile. With the offset range starting at 0 this is correct and complete, but a reimplementer who allowed negative jitter would need the mirror cases. The reference sidesteps that by keeping $j_x, j_y \ge 0$.

- **One claimed coupling I did not verify in depth.** Doc 04 (reactions) is referenced as the consumer of the burning pass's reuse of the phase machinery. I confirmed in `simulate_tick` that burning is dispatched through the same `tiles_by_phase` and a `parallel_burning` that mirrors `parallel_simulate`'s four-round loop, and that heat is sequential. The *contents* of those passes are doc 04's business and I did not describe them here beyond the scheduling reuse.
