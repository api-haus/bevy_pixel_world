# 06 — Body ↔ grid coupling

A pixel body and the cellular automaton share one grid, and each tick they edit each other through it. The body writes its pixels into the grid so the CA sees them as obstacles; the CA may destroy some of those pixels, and the body must learn of the loss; the rigid-body solver then moves the body, and the body's pixels must follow. This document is the canonical home for that per-tick reconciliation. The [architecture overview](00-architecture.md#the-master-frame-loop) gives the six-step summary; here it is expanded in full, with the data model the reconciliation reads and writes.

Three documents own the consequences of this coupling and are referenced, not restated: deriving a collider from the (possibly changed) shape ([05](05-pixel-to-body.md)), re-deriving connected components after pixel loss ([07](07-splitting.md)), and the radial removal that an explosion performs against both halves at once ([08](08-detonation.md)). Drawing the body to screen is [09](09-rendering.md).

## The pixel-body data model

A pixel body is a rigid body backed by a small cluster of pixels. It carries its own appearance in a body-local pixel grid, a boolean record of which of those cells are actually present, an offset that places that grid relative to the body's pose, and a world transform that the solver owns and updates. The grid is small — bodies are crates, planks, fragments — so the per-tick work scales with body footprint, not with the world.

| Field | Type | Meaning |
|-------|------|---------|
| Body-local pixel grid | 2D array of cells, $W \times H$ | The body's appearance and material, in body-local coordinates. Each entry is a [cell](00-architecture.md#data-model) (material, color, flags). |
| Shape mask | boolean array, $W \times H$, row-major | Which body-local cells are present. `true` means the cell belongs to the body; `false` means a hole or the cleared site of a destroyed pixel. This is the body's *shape*, the thing the world erodes and the splitter partitions. |
| Origin offset | integer 2-vector | The offset from the body's transform origin to the grid's $(0,0)$ corner. By default it centres the grid on the origin, so the transform rotates the body about its centre rather than its corner. |
| World transform | pose (translation + rotation) | Supplied and updated by the rigid-body solver. Maps body-local coordinates to world coordinates. The body does not own this — it reads it. |

The pixel grid and the shape mask are parallel: a present cell holds a real material, an absent cell is void. Writing a body cell sets both at once (the cell's material and the mask bit), and the mask is the single source of truth for *“is this body cell here?”* that readback and splitting consult.

Two pieces of per-tick bookkeeping live alongside the body, written by the blit and consumed by the clear and readback:

- **Last-blit record** — the transform actually used by the most recent blit, plus the list of world positions that blit successfully wrote (each paired with the body-local cell it came from). The clear step lifts pixels out using *these exact positions*, not a freshly recomputed footprint, so a body removes only the pixels it wrote even after the solver has since moved it, and so two bodies of the same material never clear each other's cells. Readback walks the same list to find which written cells the CA destroyed.
- **Previous-pose record** — the transform from the prior frame, kept for movement-direction reasoning.

### World ↔ local mapping

A world position is tested against the body by undoing the transform, removing the origin offset, flooring to a cell, bounds-checking, and consulting the shape mask. Let $T$ be the body's world transform with inverse $T^{-1}$, let $o$ be the origin offset, and let $(W, H)$ be the grid dimensions. A world point $p$ maps to a body-local cell:

$$\ell = \big\lfloor\, T^{-1} p - o \,\big\rfloor$$

The point lies on a present body cell exactly when it is in bounds and the mask is set there:

$$0 \le \ell_x < W \;\wedge\; 0 \le \ell_y < H \;\wedge\; \operatorname{mask}[\ell] = \text{true}$$

If either test fails the point is not on the body. The blit, clear, and readback all iterate the body's world-space axis-aligned bounding box — the floor/ceil hull of the four transformed grid corners — sampling each integer world cell's centre through this mapping; cells that pass are the body's footprint this tick. Sampling at cell centres ($p + (0.5, 0.5)$) keeps a rotated body from dropping or doubling edge cells.

## The six-step cycle

Each tick the body and the grid reconcile in six steps, straddling the single CA step. The steps split across the [simulation sub-phases](00-architecture.md#the-master-frame-loop): blit runs *before* the CA step, the post-CA readback and clear run *after* it, and the solver runs in the post-simulation phase that follows. Destruction detection actually runs twice — a pre-blit erasure pass precedes the blit, and the post-CA readback follows the CA step — for the reason given in [step 3](#3--readback--two-destruction-detection-passes-bracketing-the-blit); the six-step framing names the post-CA pass and treats the pre-blit pass as the head of the cycle.

```mermaid
sequenceDiagram
    participant Grid as CA grid
    participant Body as Pixel body
    participant Solver as Rigid-body solver

    Note over Grid,Solver: — before the CA step —
    Grid-->>Body: 0. PRE-BLIT erasure detection: prior tick's written cells<br/>now missing → retire them from the shape mask BEFORE the blit
    Body->>Grid: 1. BLIT present cells at transformed positions,<br/>flag them as body cells, recording the transform and the written positions
    Grid->>Grid: 2. DISPLACE world fluid cells the body would overlap<br/>into freed sites (do not overwrite)

    Note over Grid,Solver: — the CA step (one tick) —
    Grid->>Grid: CA runs, treats body cells as obstacles,<br/>may erode / burn / dissolve some of them

    Note over Grid,Solver: — after the CA step —
    Grid-->>Body: 3. READBACK: written cells now void or unflagged<br/>were destroyed → clear them from the shape mask
    Body->>Body: mark shape modified (→ split, doc 07)<br/>and collider stale (→ regen, doc 05)
    Body->>Grid: 4. CLEAR body cells back out (lift) so only<br/>true world cells remain

    Note over Grid,Solver: — post-simulation —
    Solver->>Solver: 5. SOLVE: integrate gravity, contacts, velocity<br/>against terrain and other bodies
    Solver-->>Body: 5. write new transform
    Body->>Body: 6. RECOVER: body cells follow the new transform<br/>as one rigid piece
```

### 1 · Blit

The body writes each present cell into the grid at its transformed world position, tagging the written grid cell with the *belongs-to-a-pixel-body* flag so the CA and the collision system can tell body pixels from world terrain. The blit records the transform it used and the list of positions it actually wrote into the body's last-blit record, so the later clear and readback can find precisely those cells. Two cells are never both blitted into the same world cell: if a target already holds another body's flagged pixel the blit skips it rather than overwriting, so overlapping bodies do not consume each other.

**Recipe — blit.** Inputs: the body's pixel grid and shape mask, its current world transform, its origin offset. Outputs: the written-positions list (world position paired with the body-local coordinate that produced it) and the transform used, both stored in the last-blit record. Begin with an empty written-positions list.

1. Compute the body's world AABB from the transform: take the four grid corners in body-local space — $(o_x, o_y)$, $(o_x + W, o_y)$, $(o_x, o_y + H)$, $(o_x + W, o_y + H)$ — transform each to world space, and take the floor/ceil hull of the four results (per the [World ↔ local mapping](#world--local-mapping)). Compute the inverse transform $T^{-1}$ once for the iteration.
2. For each integer world cell inside the AABB, form the world point at the cell's centre $p = (x + 0.5,\ y + 0.5)$ and map it to a body-local cell $\ell = \lfloor T^{-1} p - o \rfloor$. Keep the cell only when it is in bounds and the shape mask is set there (the present-cell test of the [mapping](#world--local-mapping)); skipping non-present cells is what makes the footprint the body's actual shape rather than its bounding box.
3. For each present cell, read the body's grid cell at $\ell$ as the source pixel.
4. Read the current grid cell at the target world position $p$. If it already carries the *belongs-to-a-pixel-body* flag, another body owns it — skip this cell and write nothing, so co-located bodies do not consume each other.
5. Otherwise, if the target currently holds a world cell, hand it to the displacement step (recipe 2) before writing. Displacement either relocates the occupant or leaves it in place; the blit proceeds regardless.
6. Write the source pixel into the target world cell with the *belongs-to-a-pixel-body* flag set. On a successful write, append the pair $(p,\ \ell)$ to the written-positions list.
7. After all cells, store the transform used by this blit in the last-blit record alongside the written-positions list.

```text
written ← []
aabb ← world_aabb(transform, origin, W, H)
inv ← inverse(transform)
for each world cell (x, y) in aabb:
    p ← (x + 0.5, y + 0.5)
    ℓ ← floor(inv · p − origin)              # see World ↔ local mapping
    if not in_bounds(ℓ) or not mask[ℓ]: continue
    src ← grid_cell(ℓ)
    if target_grid_cell(p).has(BODY_FLAG): continue    # another body owns it
    displace_if_fluid(p)                      # recipe 2
    write grid[p] ← src with BODY_FLAG set
    if write_succeeded: written.append((p, ℓ))
last_blit.transform ← transform
last_blit.written   ← written
```

### 2 · Displacement

When the body's footprint lands on a world cell that is already occupied, the occupant is not overwritten — a body must not silently delete terrain or fluid. The cell is instead **relocated** into a nearby freed site, and only when it is a fluid (liquid or gas); powders and solids are left in place to block the body through the solver. Throwing the displaced cell into the air as a ballistic splash instead would require the particle layer this model does not include ([02](02-cellular-automata.md#on-the-ballistic-particle-layer)).

The freed sites come from the body's own clear in the prior part of the same pass: clearing the body at its old position turns those cells void, and the blit at the new position uses that list of just-voided positions as displacement targets. When the blit is about to write a cell whose target currently holds a *liquid or gas* world cell (powders and solids are left in place, and already-flagged body cells are skipped), it pops a freed site, copies the fluid there, and wakes it so the CA carries it onward next tick. The net effect is that a moving body shoves fluid into the gap it just vacated — water and gas slosh around the body instead of being erased, while solid and powder terrain simply blocks the body via the solver.

```mermaid
flowchart LR
    subgraph before["before move"]
        direction TB
        b1["• fluid •"]
        b2["[ body ]"]
    end
    subgraph after["after move"]
        direction TB
        a1["[ body ]"]
        a2["• fluid •<br/>(relocated into<br/>the vacated site)"]
    end
    before -->|"body advances into the fluid cell;<br/>fluid relocated, not overwritten"| after
```

The displacement targets are scoped per body and consumed within that body's pass, so one body's freed sites never receive another body's displaced fluid — sharing them produced cross-body fluid trails. Each target is re-checked for a body flag before use and skipped if a body cell has since landed there.

**Recipe — displacement.** Inputs: a blit target world position and the freed-sites list for this body's pass. The freed sites are exactly the world cells this body cleared at its previous position — the clear step (recipe 4) populates this list immediately before the blit runs, so it holds the cells the body has just vacated. This recipe is invoked from blit step 5, once per target cell that already holds a world cell.

1. Read the occupant world cell at the target position. If the cell is void there is nothing to displace; return. If it already carries the *belongs-to-a-pixel-body* flag it is another body's pixel, not displaceable terrain; return.
2. Look up the occupant's material physics state. If it is a powder or a solid, leave it in place — the solver blocks the body against it — and return. Only a liquid or a gas is displaced.
3. Pop a freed site from this body's list. If the list is empty, the fluid cannot be relocated; leave it in place and return (the blit then overwrites it only if the body writes there, which the powder/solid guard and the body-flag guard above already prevent for the cases that must be preserved).
4. Re-check the popped site for the *belongs-to-a-pixel-body* flag: a body cell may have landed there since it was freed. If it is now a body cell, discard it and pop the next freed site, repeating until one is clean or the list empties.
5. Copy the occupant fluid cell into the clean freed site and wake it (mark it simulation-dirty) so the CA carries it onward next tick.

```text
occupant ← grid_cell(target)
if occupant is void or occupant.has(BODY_FLAG): return
if state_of(occupant) not in {LIQUID, GAS}: return    # powders/solids block instead
loop:
    if freed_sites empty: return                      # no room; leave in place
    site ← freed_sites.pop()
    if grid_cell(site).has(BODY_FLAG): continue        # reclaimed by a body cell
    grid[site] ← occupant
    wake(site)
    return
```

### 3 · Readback — two destruction-detection passes bracketing the blit

Destruction detection runs **twice** in the tick, once before the blit and once after the CA step, because a body's pixels can be destroyed from two sources that surface at two different moments. Both passes are the same comparison — *is each written cell still this body's flagged cell?* — applied to the same written-positions record; they differ only in when they run, which destruction source each is positioned to catch, and which bodies each covers. The body cycle places them at the two ends of the blit accordingly: the **pre-blit pass** detects external edits applied between whole ticks, and the **post-CA pass** detects destruction the CA step (and any blast) performed this tick.

This split is not an optimization. The two destruction sources arrive at different times relative to the blit, and a single detection point cannot see both: an implementation that detects body destruction *only* after the CA tick will silently drop external edits applied between ticks. The reason is the [blit](#1--blit). A between-tick edit — a brush digging through a body, a tool eroding a bomb — lands on the grid while no body system is running. The next tick's blit then re-derives the footprint from the body's current shape mask and re-writes its pixels, overwriting the edited grid cells and rebuilding the written-positions record from the present (un-eroded) shape. If destruction were inspected only after that blit and CA step, the edit would already have been erased from both the grid and the record, so the post-CA pass would see an intact body: the shape mask would never retire the dug-out cells, the body would never split along the cut, and a bomb's pixel count would never fall toward its detonation threshold ([08](08-detonation.md)). The pre-blit pass exists precisely to reconcile the between-tick edit into the shape mask *before* the blit consults it. The pre-blit pass is therefore mandatory, not an accelerator for the post-CA one.

The two passes carry distinct names in the reference and own distinct destruction sources:

| Pass | When | Destruction source it catches | Bodies covered |
|------|------|-------------------------------|----------------|
| **Pre-blit erasure detection** | Start of the body cycle, before the blit (`BeforeCATick`). | External / between-tick edits: a brush erasing pixels, an external tool. | Every body, including ones in the stabilization window. |
| **Post-CA readback** | After the CA step (`AfterCATick`), after any blast carve. | CA-step destruction (erosion, burning, dissolving) and blast removal ([08](08-detonation.md)). | Every body *except* those in the stabilization window. |

Both passes do the same two things when they find destruction: they clear the destroyed cells from the shape mask (turn the present-cell bits off), and they tag the body two ways:

- **shape-modified**, the trigger the [splitting](07-splitting.md) pass reads to test whether the remaining cells still form one connected component or several; and
- **collider-stale**, the trigger the [collider derivation](05-pixel-to-body.md) reads to re-trace and re-triangulate the outline.

This document owns only the act of *setting* these two triggers; the passes they drive are owned by 07 and 05 respectively.

The one behavioural difference between the passes is the stabilization filter. A body inside its stabilization window (see [Lifecycle gating](#lifecycle-gating)) is excluded from post-CA readback, so the solver has a few frames to push apart bodies that spawned overlapping before any overlap is misread as the world destroying pixels; but it is *not* excluded from the pre-blit erasure pass, because a brush should erase any body regardless of its settling state. Pre-blit erasure deliberately covers all bodies; post-CA readback deliberately skips stabilizing ones.

A material that merely *changed* (wood burning to ash, a cell catching fire) but is still a present body cell is not destruction, and neither pass treats it as such: the destruction predicate fires only on void or an absent body flag. A separate sync copies the CA's per-cell state changes — the burning flag, a material transformation — back into the body grid so the body keeps its altered appearance instead of overwriting it with its stored original next tick. A material change that turns a cell void-like surfaces as destruction through the void test on the *following* tick, or the sync retires its mask bit directly when it copies the changed cell back.

**Recipe — destruction detection.** Inputs: a written-positions list. Outputs: cleared shape-mask bits, plus the shape-modified and collider-stale triggers when any cell was destroyed. This single recipe is run by both passes; the pre-blit pass runs it against the *previous* tick's written positions before the next blit, the post-CA pass runs it against the current tick's written positions after the CA step.

1. Begin with an empty destroyed-coordinates list. Walk the written-positions list; each entry is a world position paired with the body-local coordinate the blit wrote there.
2. Read the current grid cell at the world position. Decide its fate:
   - The cell is void, or it has lost the *belongs-to-a-pixel-body* flag → it was **destroyed**. Append its body-local coordinate to the destroyed list.
   - The cell is still this body's flagged cell → it survived; leave it.
   - The world position falls in a chunk that is not currently resident → treat it as *not* destroyed (absence of data is not evidence of erosion). Skip it.
3. For each destroyed body-local coordinate, clear its bit in the shape mask (turn the present-cell bit off).
4. If the destroyed list is non-empty, raise the **shape-modified** trigger (read by the [split](07-splitting.md) pass) and the **collider-stale** trigger (read by the [collider derivation](05-pixel-to-body.md)). This document owns only the act of setting these triggers.

```text
destroyed ← []
for (p, ℓ) in written:
    cell ← grid_cell(p)
    if not resident(p): continue                       # chunk paged out — not destruction
    if cell is void or not cell.has(BODY_FLAG):
        destroyed.append(ℓ)
for ℓ in destroyed:
    mask[ℓ] ← false
if destroyed not empty:
    raise(shape_modified); raise(collider_stale)
```

The post-CA pass additionally merges its destroyed list with any already recorded for the body that tick before clearing the mask, so a body destroyed by both a blast and CA erosion in one tick retires both sets of bits. The pre-blit pass, running alone at the start of the cycle, has no prior list to merge and clears the mask immediately.

**Placement in the schedule.** The two passes sit in the two simulation sub-phases that bracket the CA step. In the reference (`bodies_plugin.rs:83-88`, `bodies_plugin.rs:91-105`) the `BeforeCATick` sub-phase chains the pre-blit erasure detection (`detect_external_erasure`, `readback.rs:42-85`) ahead of the blit (`update_pixel_bodies`), and the `AfterCATick` sub-phase chains the post-CA readback (`readback_pixel_bodies`, `readback.rs:95-144`) after the blast carve and ahead of the split. The shared predicate is `detect_destroyed_from_written` (`blit.rs:322-341`): a written cell is destroyed when its grid cell is void or has lost the body flag, and a written cell whose chunk is not resident is treated as surviving. The stabilization difference is the query filter — the post-CA pass excludes stabilizing bodies (`Without<Stabilizing>`, `readback.rs:98`), the pre-blit pass applies no such filter (`readback.rs:45`).

### 4 · Clear

With the body's losses recorded, the body's cells are lifted back out of the grid so that only true world cells remain before the solver runs. The clear visits the written positions and voids each cell that is still flagged as a body cell, skipping any the CA already turned into world material. Because it clears exactly the recorded positions, a body removes only its own contribution and leaves co-located world pixels untouched. The voided sites become the displacement targets for the next blit (step 2).

**Recipe — clear.** Inputs: the written-positions list from the most recent blit. Outputs: voided world cells where the body's pixels stood, and the freed-sites list that recipe 2 consumes on the next blit. In the reference the clear at the body's old position and the blit at its new position run back to back, so the just-freed sites are still in hand when displacement needs them; conceptually it is the same lift described here.

1. Begin with an empty freed-sites list.
2. Walk the written-positions list. For each entry, read the current grid cell at its world position.
3. If the cell still carries the *belongs-to-a-pixel-body* flag, it is the body's pixel and is lifted: set it to void and append its world position to the freed-sites list.
4. If the cell has lost the body flag, the CA already turned it into world material — leave it untouched. Voiding it would delete terrain the world placed there, and it is not a freed site for this body.
5. Hand the freed-sites list to the next blit's displacement step (recipe 2).

```text
freed ← []
for (p, ℓ) in last_blit.written:
    cell ← grid_cell(p)
    if cell.has(BODY_FLAG):
        grid[p] ← void
        freed.append(p)
    # else: CA reclaimed this cell as world material — leave it
freed_sites ← freed                                    # consumed by recipe 2
```

### 5 · Solve

The rigid-body solver now sees a grid containing only world terrain and other bodies' colliders, and integrates one step: gravity, contacts against terrain colliders and against other body colliders, and velocity. The solver is conventional and owns the body's transform; this spec treats it as a black box that consumes colliders and produces a new pose. The collider it collides against is the one [05](05-pixel-to-body.md) derives, regenerated this frame if readback marked it stale. The solver writes each body a new transform.

### 6 · Recover

Each body cell's new world position follows directly from the body's new transform: the body moves as one rigid piece, and every present cell is re-placed by applying the updated transform to its fixed body-local coordinate. There is no per-cell integration — the cluster is rigid, so one pose recovers the positions of all its cells, which is exactly what the next tick's blit (step 1) does when it maps body-local cells through the new transform.

The collider's triangles play no part in this recovery. A rigid body's pixels are addressed by their fixed body-local coordinates carried through the single body transform, so one pose is the complete addressing scheme; the triangles of [05](05-pixel-to-body.md) exist only as collision geometry, never as a per-pixel coordinate system. (An equivalent scheme would store each pixel's coordinate *within its collider triangle* and recover position from that triangle's pose — because the body is rigid, both resolve a pixel to the same world cell, and the body-local-plus-transform form is the simpler of the two.)

**Recipe — recover.** Inputs: the body's shape mask and the new transform the solver wrote. Output: each present cell's world position under the new pose. Recovery is not a separate write pass — it is the forward direction of the [World ↔ local mapping](#world--local-mapping), and the next tick's blit (recipe 1, step 2) performs exactly this computation when it maps body-local cells through the new transform.

1. The addressing scheme is the body-local coordinate plus the rigid transform: nothing is stored per cell beyond the shape-mask bit, and no per-cell velocity or position is integrated.
2. For each present body-local cell $\ell$ (its mask bit set), its new world position is the new transform applied to $\ell$ offset by the origin — the forward map $T(\ell + o)$, inverse to the blit's $\ell = \lfloor T^{-1} p - o \rfloor$.

```text
for each ℓ with mask[ℓ]:
    world_pos(ℓ) ← transform · (ℓ + origin)            # forward of the World ↔ local mapping
```

### Why bodies occupy the grid during the CA step

The ordering is deliberate. Blitting the body in *before* the CA step (step 1) and clearing it *after* (step 4) means the automaton runs while the body's pixels sit in the grid as ordinary occupied cells. That is what makes sand pile on a crate and water flow around it within the same tick — the CA sees the body as an obstacle and resolves around it, with no special case for bodies in the movement rules. The body occupies the grid only for the span of that one CA step: present for the automaton, then lifted back out before the solver moves it. The two reconciliation directions bracket this window — the world's edits flow into the body at readback (step 3), and the body's motion flows into the pixels at recovery (step 6).

## Lifecycle gating

Two short-lived conditions guard a body around the moments it is most fragile — just spawned, or just split — so that the reconciliation above does not misfire before the solver has settled the body. They are lifecycle context, not part of the per-tick cycle.

| Marker | Set when | Effect while present |
|--------|----------|----------------------|
| Shape-modified | Readback (or early erasure) retired one or more mask bits this tick. | Signals the [split](07-splitting.md) pass to re-test connectivity. Transient — consumed the same frame. |
| Collider-stale | Readback (or early erasure) changed the shape this tick. | Signals the [collider derivation](05-pixel-to-body.md) to re-trace and re-triangulate. Transient — consumed when the collider regenerates. |
| Awaiting-collision | A body is loaded/spawned over terrain whose collision tiles are not yet meshed. | The body is held out of the blit/clear cycle (it does not write itself into the grid) until every terrain tile it overlaps has a cached collider, so it cannot fall through un-meshed ground. The set of required tiles is the body's footprint expressed in tiles. |
| Stabilizing | A body has just activated (notably a fresh split fragment), within a short window after it begins simulating. | Readback's destruction detection is suppressed for this body, giving the solver a few frames to push apart bodies that spawned overlapping before any overlap is misread as the world destroying pixels. External (brush) erasure is *not* suppressed — only CA-destruction readback is. |

The intent is a clean handoff: a freshly loaded or split body stays inert (awaiting-collision) until the terrain it needs is collidable, then activates with a brief stabilization window (stabilizing) during which false erasure is ignored while the solver separates overlaps, after which it participates fully in the six-step cycle. See *Side notes* for the parts of this handoff that are only partially wired in the reference.

## Side notes / observations / complaints

- **The two lifecycle markers are aspirational, not fully wired in the reference.** I traced every use of both at current HEAD:
  - *Awaiting-collision* exists as a component and is read by the blit/clear cycle as a `present ⇒ skip` guard, but **no system currently inserts it** on any body. The actual load-time gating that prevents fall-through is done entirely by a separate *pending-bodies* queue keyed on `required_tiles`: a body waits in that queue until its tiles are cached and is only then spawned, already dynamic. So the “held static, then upgrade to dynamic” story in the marker's own doc-comment is not the path the active loader takes — the loader spawns straight to dynamic once tiles are ready, and the marker is effectively dead for loaded bodies. The brief asked me to present this as lifecycle context; I did, but flagging that the on-disk reality is the pending-queue gate, with the component as an unused alternate mechanism.
  - *Stabilizing* is inserted only on split fragments, and is read as a `Without<Stabilizing>` filter that suppresses CA-destruction readback. But **no system decrements its `frames_remaining` or ever removes it.** As written, a split fragment that gets the marker keeps it forever, so its CA-destruction readback is suppressed permanently — it can still be erased by a brush (that path ignores the marker by design) but the world's CA can never erode it through readback. Either there is a decrement system I could not find anywhere under the crate, or this is a latent bug: the stabilization window never closes. I left the document describing the *intended* behaviour (a window that expires) and called the gap out here rather than documenting a non-existent expiry system as if it ran.
- **Displacement is narrower than the talk implies.** The talk's vivid framing is pixels *thrown into the air* via the particle system; the reference has no particle system in this path at all — it is a same-tick relocation of *fluids only* into sites the body just vacated. Powders and solids are not displaced; they block the body through the solver instead. The “splash” visual the talk shows emerges from fluids being shoved into vacated cells and then re-simulated, not from ballistic ejection. Worth being explicit about in the spec so a re-implementer does not build a particle subsystem this step does not need.
- **The written-positions list is load-bearing in a way that is easy to miss.** Three correctness properties all rest on the body clearing/reading *the exact positions it wrote* rather than recomputing a footprint: same-material bodies not clearing each other's pixels, displacement targets being correctly scoped per body, and readback attributing destruction to the right cell after the solver has moved the body. A re-implementer who “optimises” by recomputing the footprint from the current transform on the clear/readback side will reintroduce all three bugs (cross-body clearing, fluid trails, mis-attributed erosion). I treated the written-positions record as part of the data model for this reason.
- The brief's step ordering (blit → CA → readback → clear → solve → recover) matches the schedule's sub-phases, but in the actual after-CA chain `sync_simulation_to_bodies` (material/flag sync) runs *before* `readback_pixel_bodies`, and detonation processing sits between them. I folded the sync into step 3's prose as a sibling of destruction-readback rather than inventing a seventh step, since it is the same written-vs-present comparison reading a different field; detonation is doc 08's and I did not cover it.
- **Destruction detection is two passes, not one, and the pre-blit pass is load-bearing.** I revised step 3 to present the pre-blit `detect_external_erasure` (`readback.rs:42-85`, in `BeforeCATick`) and the post-CA `readback_pixel_bodies` (`readback.rs:95-144`, in `AfterCATick`) as a co-equal two-pass structure, because an earlier draft presented the pre-blit pass as a subordinate "variant" of the after-CA readback. The two passes are mandatory for different reasons: post-CA readback catches CA-step and blast destruction, while pre-blit erasure catches edits applied to the grid between whole ticks (brush dig, external tool). Without the pre-blit pass, the next blit re-derives the footprint from the still-intact shape mask and overwrites the edited cells before any after-CA inspection runs, so the edit is silently dropped — the body never splits on a dig and a bomb's count never falls toward threshold. The doc-comment on `detect_external_erasure` states this ghost-pixel reason directly (`readback.rs:25-41`).
- **Corrected the destruction predicate.** An earlier draft of step 3's recipe listed three disjuncts (void, no body flag, *or different material*). The actual predicate `detect_destroyed_from_written` (`blit.rs:330`) is only the first two — void or absent body flag; a material change on a still-flagged cell is not destruction and is handled by `sync_simulation_to_bodies` instead. I removed the spurious third disjunct from the recipe.
