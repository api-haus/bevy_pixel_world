# 01 — World grid

This document specifies the grid's representation and lifecycle: how a chunk stores its cells, how a small window of chunks is held resident in a recycled pool, how a chunk is subdivided into tiles for dirty tracking and collision tracking, and how the dirty-rectangle mechanism decides which cells still need simulating. The spatial hierarchy, the cell fields, and the reference constants are defined in [00 — Architecture](00-architecture.md); this document does not restate them and refers to them where they are needed. The cellular-automata rules that read and edit cells are [02](02-cellular-automata.md); the checkerboard scheduling that consumes dirty rectangles is [03](03-parallel-scheduling.md); the heat field's separate dirty tracker is [04](04-reactions.md); collision meshing is [05](05-pixel-to-body.md).

## The chunk and its cell buffer

A chunk is a $C \times C$ block of cells ($C = 512$; see [Conventions](00-architecture.md#conventions)) and is the unit of residency and persistence. Its pixels live in one row-major 2D buffer: a flat array of `Cell` of length $C^2$, indexed by the row-major formula from [00](00-architecture.md#conventions) where the width is the chunk size $C$. Row $0$ is the bottom of the chunk, consistent with the Y-up convention. The buffer is the only per-cell storage; the tile, the dirty rectangle, and the heat field are all coarser overlays that index *into* the same chunk, never copies of the cells.

A chunk also carries the coarser per-tile and per-chunk bookkeeping that the rest of this document defines: a flat array of per-tile dirty rectangles, a flat array of per-tile collision-dirty flags, and the downsampled heat field with its own dirty tracker ([04](04-reactions.md)). A chunk knows its own world position when it is resident and holds no position when it is recycled back into the pool.

| Field | Type | Meaning |
|-------|------|---------|
| `pixels` | row-major buffer of `Cell`, length $C^2$ | The per-cell simulation data. The canonical home of every pixel. |
| `pos` | optional chunk position | The chunk's world position when resident; absent while the chunk sits in the pool. The optionality *is* the residency bit. |
| `tile_dirty_rects` | array of dirty rectangles, length (tiles-per-chunk)² | One [dirty rectangle](#the-dirty-rectangle) per tile; drives CA scheduling. |
| `tile_collision_dirty` | array of booleans, length (tiles-per-chunk)² | One [collision-dirty flag](#per-tile-collision-dirty-flag) per tile; drives mesh regeneration ([05](05-pixel-to-body.md)). |
| `heat` | downsampled field, length (heat-grid)² | The reaction field, $4\times$ coarser than pixels; ephemeral, not persisted ([04](04-reactions.md)). |
| `heat_dirty` | heat dirty tracker | The heat field's own per-tile activity tracker; owned by [04](04-reactions.md), not the same structure as `tile_dirty_rects`. |
| `from_persistence` | boolean | Whether this chunk's pixels were loaded from disk rather than procedurally seeded. |

The flat tile arrays are indexed by the same row-major formula at tile granularity: a tile at $(t_x, t_y)$ within a chunk is at array index $t_y \cdot (C/S) + t_x$, where $S$ is the tile size and $C/S$ is the tiles-per-chunk edge count.

## Spatial nesting and residency

The world nests chunk ⊃ tile ⊃ cell, with the heat field as a downsampled sibling of the tiles, and a fixed-size pool holds the chunks that are resident.

```mermaid
flowchart TD
  subgraph Pool["Recycled chunk pool — fixed size = residency window area"]
    direction LR
    S0["slot 0"]
    S1["slot 1"]
    Sdots["…"]
    Sn["slot 11"]
  end
  W["World position → slot<br/>(active map: chunk position → slot index)"]
  Pool -->|"a resident slot holds one Chunk"| C
  W -.->|"resolves a chunk position to a slot"| Pool

  subgraph C["Chunk — 512×512 cells"]
    direction TB
    CB[("Cell buffer<br/>row-major, 512² cells")]
    subgraph Tiles["16×16 = 256 tiles, 32×32 cells each"]
      T["Tile<br/>· dirty rectangle<br/>· collision-dirty flag"]
    end
    Heat["Heat field — 128×128 (4× downsampled)<br/>+ heat dirty tracker (doc 04)"]
  end

  C --> Tiles --> Cell["Cell / pixel — 1 atom"]
  CB -.->|"a tile is a 32×32 view into the buffer"| Tiles
  C -.->|"downsampled 4×"| Heat
```

### The residency window and the chunk pool

Only a small rectangular window of chunks is resident in memory and simulated at any moment; the rest is paged out. The reference pool is fixed at $4 \times 3 = 12$ chunk-sized buffers, pre-allocated once and recycled forever; the live window the position generator actually activates is somewhat smaller (see the side notes below). Disk paging itself — what is written out and read back — is out of scope here ([README scope](README.md#scope)); this document covers only the in-memory residency the window implies.

The pool decouples a chunk's *storage location* (a stable slot index) from the *world position* currently assigned to that slot. Each slot owns one pre-allocated chunk buffer plus lifecycle bookkeeping, and a side map resolves an active chunk position to its slot index. Because the buffers never reallocate, streaming the window is a matter of reassigning positions to existing slots, not allocating and freeing memory.

| Slot field | Meaning |
|------------|---------|
| `chunk` | The pre-allocated chunk buffer this slot owns for its whole life. |
| `lifecycle` | The slot's state in the residency state machine (below). |
| `pos` | The world position assigned while resident; absent in the pool. |
| `modified` | Whether the chunk's pixels were edited since it was last persisted; gates whether release must save. |

A slot moves through a small lifecycle. The window assigns it a position and it becomes resident; when the window moves on, the slot is released back to the pool. Two intermediate states cover asynchronous loading from disk and procedural seeding before the chunk's pixels are valid; the simulation skips a slot until it reaches the resident state.

```mermaid
stateDiagram-v2
  [*] --> InPool
  InPool --> Loading: assigned a position,<br/>persistence enabled
  InPool --> Seeding: assigned a position,<br/>seed directly
  Loading --> Seeding: disk I/O finished<br/>(loaded or absent)
  Seeding --> Resident: pixels valid,<br/>chunk simulated & drawn
  Resident --> InPool: window moved on →<br/>save if modified, then reset
```

### Assigning, recycling, and resetting a chunk

Streaming compares the window's visible positions before and after a center change. The positions that leave are released; the positions that enter acquire a free slot. Concretely:

1. **Acquire.** A position entering the window takes the first free slot from the pool, assigns the position to both the slot and the chunk, and moves the slot toward the resident state. If no slot is free the assignment is dropped — the pool cannot hold more than the window's worth of chunks by construction.
2. **Release.** A position leaving the window relinquishes its slot. If the chunk was modified since its last persist, its pixels are handed to persistence first (with body-blitted cells excluded, since bodies are stored separately — see [06](06-body-feedback.md)). The slot is then reset.
3. **Reset.** Resetting a slot clears the chunk's assigned position, fills the entire cell buffer with *void*, zeroes the heat field, and returns the slot to the free pool. This is what makes a recycled buffer safe to hand to a different world position: no stale pixels survive.

A freshly seeded chunk enters the world already full of material, so every one of its cells must be considered for simulation on the first tick. Seeding therefore marks the chunk **fully dirty** — every tile's dirty rectangle is set to cover its whole $S \times S$ extent — and activates the whole heat tracker ([04](04-reactions.md)). The collision-dirty flags start set on a newly constructed chunk for the same reason: the first collision pass must mesh the entire chunk.

The residency window's geometry — how a center position maps to the set of visible chunk positions — follows the chunk-level decomposition in [00](00-architecture.md#conventions); this document does not re-derive it.

## The tile

A tile is an $S \times S$ block of cells ($S = 32$), and a chunk is exactly $(C/S) \times (C/S) = 16 \times 16 = 256$ tiles. The tile is the unit of three things, each owned by a different document:

- **Dirty tracking** — each tile carries a [dirty rectangle](#the-dirty-rectangle) recording which of its cells still need simulating (this document).
- **Parallel scheduling** — tiles are the grain at which the checkerboard phases dispatch work ([03](03-parallel-scheduling.md)).
- **Collision meshing** — each tile carries a [collision-dirty flag](#per-tile-collision-dirty-flag) and is meshed independently ([05](05-pixel-to-body.md)).

A tile owns no cells of its own; it is a $32 \times 32$ window into the chunk's cell buffer plus the small per-tile bookkeeping above.

## The dirty rectangle

Each tile holds a **dirty rectangle**: the tile-local bounding box of cells that still need simulating, plus a short cooldown so a tile keeps updating for a couple of ticks after its last activity. The cooldown exists because settled falling-sand oscillates — a grain that appears to have stopped can be nudged by a neighbour a tick later — so a tile that went quiet this tick is given a grace period before it is allowed to sleep. A tile with no dirty rectangle is *asleep* and is skipped entirely by the CA. This is the optimization the talk shows as the red rectangles over only the moving regions of a settling scene (scenes 79–80); the static world carries no dirty rectangles and costs nothing.

The bounding box is stored as four tile-local coordinates in $[0, S)$.

| Bounds field | Meaning |
|--------------|---------|
| `min_x`, `min_y` | Lower corner of the dirty box, tile-local. |
| `max_x`, `max_y` | Upper corner of the dirty box, tile-local. |

The dirty rectangle itself is a tiny two-frame state machine. It separates the box being *accumulated for the next tick* from the box being *simulated this tick*, so that edits made while a tile is being simulated land in next tick's box rather than corrupting the box currently driving the sweep.

| Dirty-rect field | Meaning |
|------------------|---------|
| `next` | The box accumulated by this tick's activity, to be simulated next tick. Absent when nothing was touched. |
| `current` | The box simulated this tick. Absent when the tile is asleep. |
| `cooldown` | Ticks of life remaining: $2$ = fully awake, $1$ = cooling, $0$ = asleep. |

### Cooldown state machine

```mermaid
stateDiagram-v2
  [*] --> Asleep
  Asleep --> Awake: a cell is marked dirty<br/>(expand → cooldown = 2)
  Awake --> Awake: more activity this tick<br/>(expand → cooldown = 2)
  Awake --> Cooling: tick with no new activity<br/>(cooldown 2 → 1)
  Cooling --> Awake: a cell is marked dirty<br/>(expand → cooldown = 2)
  Cooling --> Asleep: tick with no new activity<br/>(cooldown 1 → 0, current cleared)
```

Three operations drive this machine, and the scheduler calls them in a fixed order per tile per tick ([03](03-parallel-scheduling.md)):

1. **Expand** records activity. Marking a cell dirty grows the tile's `next` box to include that cell — opening it if it was absent — and resets `cooldown` to $2$. Expand is the only thing that ever wakes a tile or refreshes its cooldown.
2. **Tick** advances the frame, called once at the start of a tile's simulation. It merges `next` into `current` (the union of the two boxes), so this tick simulates everything carried over plus everything newly touched. If no activity was recorded since the last tick (`next` is absent), it decrements `cooldown`. It then clears `next` so the tick's own expand calls accumulate cleanly. Finally, if `cooldown` has reached $0$, it clears `current`, putting the tile to sleep.
3. **Read** returns the box to simulate. It yields `current` while `cooldown` is positive and nothing while the tile is asleep.

The **fully-dirty** construction is the same machine seeded with both boxes covering the entire tile and the cooldown set to $2$; it is what a freshly seeded chunk uses (see [Assigning, recycling, and resetting a chunk](#assigning-recycling-and-resetting-a-chunk)) so the first tick sweeps every cell.

### Marking a cell dirty across tile boundaries

A cell is marked dirty by addressing its tile and expanding that tile's rectangle at the cell's tile-local position. Because the CA reads a cell's neighbours, a cell sitting on a tile's edge can influence the adjacent tile, so marking a boundary cell also expands the neighbouring tile's rectangle at the matching edge — waking the neighbour if it was asleep.

The rule, given a cell at chunk-local $(x, y)$ decomposed into tile $(t_x, t_y)$ and tile-local $(p_x, p_y)$:

1. Expand tile $(t_x, t_y)$ at $(p_x, p_y)$.
2. If $p_x = 0$ and a tile exists to the left, expand tile $(t_x - 1, t_y)$ at its right edge $(S-1, p_y)$.
3. If $p_x = S-1$ and a tile exists to the right, expand tile $(t_x + 1, t_y)$ at its left edge $(0, p_y)$.
4. If $p_y = 0$ and a tile exists below, expand tile $(t_x, t_y - 1)$ at its top edge $(p_x, S-1)$.
5. If $p_y = S-1$ and a tile exists above, expand tile $(t_x, t_y + 1)$ at its bottom edge $(p_x, 0)$.

The neighbour checks are clamped to the chunk: a cell on the chunk's outermost tile edge does not propagate into an adjacent chunk through this mechanism. Cross-chunk continuity at the CA level is handled by the scheduler ([03](03-parallel-scheduling.md)), not by the dirty rectangle.

## Per-tile collision-dirty flag

Independently of the dirty rectangle, each tile carries a boolean **collision-dirty** flag marking whether its collision mesh must be regenerated. A cell whose material changes sets its tile's flag, because the tile's outline may have changed. As with the dirty rectangle, a change at a tile boundary also sets the adjacent tile's flag — but for a distinct reason: collision meshes sample a one-pixel border into the neighbour, so a cell on the edge of one tile participates in the neighbour's mesh. The set of tiles whose flags are set feeds the mesh-regeneration pass in [05](05-pixel-to-body.md); the meshing algorithm itself is not documented here. The flag is cleared once the tile has been re-meshed.

This is a coarser signal than the dirty rectangle — a single boolean per tile rather than a bounding box with a cooldown — because collision geometry is regenerated wholesale per tile, not swept cell-by-cell.

## Coordinate spaces for the grid

The world-to-chunk and world-to-local decomposition by floored division and modulo is defined in [00](00-architecture.md#conventions) and is not repeated. This document adds the tile-level spaces.

A world position $p = (p_x, p_y)$ lands in the tile obtained by floored division by the tile size $S$:

$$\text{tile} = \left(\left\lfloor \tfrac{p_x}{S} \right\rfloor,\ \left\lfloor \tfrac{p_y}{S} \right\rfloor\right)$$

Floored division (round toward $-\infty$) is required for the same reason as at chunk granularity: negative coordinates must map to the tile below-and-left, not toward zero. Tile positions are world-space (a tile index spanning the whole infinite world), distinct from the tile-local $(t_x, t_y)$ index used *within* a chunk's flat tile array.

Converting a **world rectangle** to the **range of tiles it overlaps** gives the inclusive tile bounds, again by floored division — the minimum corner directly, and the maximum corner from the rectangle's last cell (one short of its exclusive far edge):

$$t_{\min} = \left(\left\lfloor \tfrac{r_x}{S} \right\rfloor,\ \left\lfloor \tfrac{r_y}{S} \right\rfloor\right)$$

$$t_{\max} = \left(\left\lfloor \tfrac{r_x + w - 1}{S} \right\rfloor,\ \left\lfloor \tfrac{r_y + h - 1}{S} \right\rfloor\right)$$

for a rectangle with lower corner $(r_x, r_y)$, width $w$, and height $h$. The overlapping tiles are every $(t_x, t_y)$ with $t_{\min,x} \le t_x \le t_{\max,x}$ and $t_{\min,y} \le t_y \le t_{\max,y}$. Subtracting one before the division on the far corner is what keeps a rectangle whose far edge lands exactly on a tile boundary from spuriously including the next tile. This range query is how the simulation-bounds viewport cull (and any world-space region operation) finds the tiles it must touch.

## Side notes / observations / complaints

- **Pixel-tile and heat-tile dimensions coincide at 32 px but are independent grids.** A pixel tile is $32 \times 32$ pixels; a heat tile is $8 \times 8$ heat cells, which is also $32 \times 32$ pixels since heat cells are $4 \times 4$. They are tracked by two completely different structures (a per-tile dirty *rectangle* with a 2-tick cooldown for pixels; a 256-bit *bitmask* with a per-tile 4-tick cooldown for heat) living side by side on the chunk. The numeric coincidence is convenient but not load-bearing, and a spec reader should not assume one tracker can stand in for the other. Heat's tracker is doc 04's; only the pixel dirty rectangle is owned here.

- **The heat-tile cooldown is 4 ticks, the pixel cooldown is 2.** These are different constants for the two trackers. The [00 constants table](00-architecture.md#conventions) lists only the pixel dirty-rect cooldown (2). If doc 04 does not state the heat cooldown (4) the value is currently undocumented at the spec level.

- **The residency-window arithmetic is asymmetric and off-center.** The window is $4 \times 3$, and the reference maps a center to visible positions using a half-extent that floor-divides by 2, then iterates a *half-open* range `(c - hw)..(c + hw)`. For width 4 (`hw = 2`) this yields columns $\{c-2, c-1, c, c+1\}$ — four chunks, but the center sits at the *third* column, not the middle. For height 3 (`hh = 1`) it yields rows $\{c-1, c\}$ — only **two** rows, not three. So the live window is effectively $4 \times 2 = 8$ resident positions even though the pool reserves $12$ slots. This looks like an off-by-one (a half-open range where a closed one was intended): the talk and the constants advertise "keep 12," but the position generator hands out 8. Worth flagging to the spec author — either the code has a latent bug or the window is deliberately smaller than the pool, and the spec should not present "$4 \times 3 = 12$ resident" as the simulated reality without checking which.

- **"Fully dirty" on seeding marks every cell, but the collision-dirty flags are initialized set at chunk *construction*, not at seeding.** A newly constructed (pool) chunk already has all collision flags set; seeding additionally sets the dirty rectangles full and activates heat. The three "everything is dirty" initializations are spread across two different moments (construction vs. seeding), which is easy to miss when reasoning about a recycled chunk — reset fills pixels with void and zeroes heat but does not re-touch the collision flags, relying on the next seed/edit to set them. A reader rebuilding this should decide deliberately where each "mark all dirty" belongs rather than inheriting the reference's split.

- **Chunk size 512 vs. the talk's 64.** The talk uses "64×64 chunks" for the *dirty-rect / threading* grain (scene 79) and "512×512" for the *streaming* grain (scene 93) — two different things both called "chunk" in the talk. This spec already disambiguates them as *tile* (32) and *chunk* (512); the reference's tile is 32, not the talk's 64. The factor-of-two difference in the dirty grain is a tuning choice, not a contradiction, but a reader cross-referencing the talk will see "64" and should map it to this spec's *tile*, not *chunk*.
