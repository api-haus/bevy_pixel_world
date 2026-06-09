# 00 — Architecture

This document is the map. It defines the two simulations and how they are coupled, the spatial hierarchy every other document assumes, the core data model, the master frame loop, and the vocabulary and conventions used throughout the spec. Every later document is a zoom-in on one box of the picture drawn here.

## The dual simulation

The engine runs two simulations over the same space and reconciles them once per frame.

- **The cellular automaton (CA)** is the world: an unbounded 2D grid of *cells*, each holding one *material*. Materials fall, flow, rise, burn, and displace each other by local rules. This is the "falling sand" half. It is single-buffered — a cell exists in exactly one place, so the update mutates the grid in place.
- **The rigid-body simulation** is a conventional 2D physics solver (bodies, colliders, velocities, gravity, contacts). Each rigid body in it is backed by a small cluster of pixels — a *pixel body* — that carries the body's appearance and material.

Neither is authoritative alone. The world can destroy a body's pixels (dig through a falling crate; explode it); a body can shove world pixels out of the way as it moves. The coupling is the interesting part of the engine, and it happens at well-defined points in the frame:

```mermaid
flowchart LR
  subgraph World["Cellular automaton (the grid)"]
    G[("Pixel grid<br/>single buffer")]
  end
  subgraph Bodies["Rigid-body solver"]
    B[("Pixel bodies<br/>+ colliders")]
  end
  G -- "blit body pixels in,<br/>CA may destroy them" --> B
  B -- "carve collider from pixels,<br/>recover pixel positions from transform" --> G
  G -. "displace pixels a body<br/>would overlap" .-> G
```

The three coupling mechanisms, each owned by a later document:

1. **Pixels → collider.** A pixel cluster is converted into a physics collider by tracing its outline and triangulating it ([05](05-pixel-to-body.md)).
2. **Grid ↔ body each tick.** A body's pixels are written into the grid before the CA step and read back after, so the CA and the body see each other; displaced world pixels are ejected ([06](06-body-feedback.md)).
3. **Topology changes.** Losing pixels can disconnect a body into pieces ([07](07-splitting.md)); an explosion removes pixels from both world and bodies at once ([08](08-detonation.md)).

## Spatial hierarchy

The world is addressed at four nested granularities. Each level exists for a specific reason; conflating them is the main source of confusion when reading falling-sand code.

```mermaid
flowchart TD
  W["World — unbounded, addressed in i64 pixels"]
  C["Chunk — 512×512 px — residency & persistence unit"]
  T["Tile — 32×32 px — dirty-tracking, scheduling & collision unit"]
  P["Cell / pixel — 1 px — the simulated atom (material, color, …)"]
  W --> C --> T --> P
  C -.->|"downsampled 4×"| H["Heat cell — 4×4 px — reaction field (optional)"]
```

| Level | Size | Role | Why this level exists |
|-------|------|------|------------------------|
| **World** | unbounded | The coordinate space. | Positions are `i64` so the world never overflows; it is conceptually infinite. |
| **Chunk** | 512×512 px | The unit of residency and persistence. | Only a small window of chunks is kept in memory and simulated; the rest is paged out. |
| **Tile** | 32×32 px | The unit of *dirty tracking*, *parallel scheduling*, and *collision meshing*. | Fine enough that a settled region sleeps cheaply; coarse enough that scheduling overhead is small. There are 16×16 = 256 tiles per chunk. |
| **Cell / pixel** | 1 px | The simulated atom. | One material per cell; the CA rules are defined cell-to-cell. |
| **Heat cell** | 4×4 px | The reaction field sample ([04](04-reactions.md)). | Temperature varies slowly in space, so it is simulated on a grid 4× coarser than pixels to save work. |

The reference constants are collected in [Conventions](#conventions); a real re-implementation may retune them, but the *roles* are fixed.

## Data model

Three structures carry essentially all state. Each has a canonical home document for its full definition; the summary here is the shared contract.

**Cell** — the atom of the grid. The reference packs four small fields into one struct, kept tiny because there are millions of them. This is one point in a *static data-layer design space*: the engine ships as a source library, and a game compounds its own compile-time set of per-cell layers on it (a wider colour, a decal layer, no stored damage, …), each layer free in format and resolution. See [10 — The data-layer architecture](10-data-model.md#the-data-layer-architecture-a-static-extension-problemspace) for the invariants, the factors, and what is deliberately left to the developer.

| Field | Meaning |
|-------|---------|
| `material` | Index into the material registry. Index `0` is *void* (empty space / air). |
| `color` | Per-cell palette index, used for shading variation (see [09](09-rendering.md)). |
| `damage` | Accumulated damage, for effects that erode a cell over time. |
| `flags` | Bit set: dirty, solid/powder, falling, burning, *belongs-to-a-pixel-body*, … |

**Material** — the static descriptor a cell's `material` indexes. It defines the *physics state* (solid, powder, liquid, gas) and the parameters the rules read (density, dispersion, flammability, …). Full table and semantics in [02](02-cellular-automata.md).

**Pixel body** — a rigid body backed by pixels. It owns a small body-local pixel grid, a boolean *shape mask* of which cells belong to it, an origin offset, and a world *transform* supplied by the solver. Full definition in [06](06-body-feedback.md).

The `belongs-to-a-pixel-body` cell flag is the seam between the two halves: it marks grid cells that are currently a body's pixels blitted in, so the CA and the collision system can treat them specially.

## The master frame loop

Each frame runs four ordered phases. The middle phase is where the two simulations meet; it is further split around the single CA step so bodies can position themselves relative to it.

```mermaid
flowchart TD
  subgraph Pre["1 · Pre-simulation"]
    A1[Update residency window:<br/>load / evict chunks]
    A2[Finalize newly spawned bodies]
  end
  subgraph Sim["2 · Simulation"]
    direction TB
    B1["Before CA: blit each body's pixels into the grid<br/>(flag them; displace blockers)"]
    B2["CA step: physics · burning · heat<br/>(one tick, parallel — doc 03)"]
    B3["After CA: read back destroyed pixels,<br/>split disconnected bodies, clear body pixels"]
    B1 --> B2 --> B3
  end
  subgraph Post["3 · Post-simulation"]
    C1["Regenerate dirty collision meshes (doc 05)"]
    C2["Step the rigid-body solver; apply new transforms"]
    C3[Flush persistence]
  end
  Pre --> Sim --> Post
```

The per-tick coupling — the heart of the engine, expanded in [06](06-body-feedback.md) — is this sequence:

1. **Blit** every body's pixels into the grid at their transformed positions, flagged as body pixels. Any world pixel the body would overlap is **displaced** (ejected) rather than overwritten.
2. **Run one CA step.** The CA now treats body pixels as obstacles, so sand piles on a crate and water flows around it; the CA may also destroy body pixels (e.g. erosion, fire).
3. **Read back.** Compare the grid to what was blitted: a body pixel that is no longer present was destroyed, so remove it from the shape mask.
4. **Clear** the body pixels from the grid (lift them back out), leaving only true world pixels.
5. **Step the solver.** Body colliders collide against terrain colliders and each other; velocities and gravity integrate.
6. **Recover positions.** Each body pixel's world position is recovered from the body's new transform — the body moves as one rigid piece, and its pixels follow.

This is the same idea as the talk's "take the rigid pixels out, run sand and physics one step, put them back, and throw any pixel that's in the way into the air" — reordered so bodies are *present* in the grid during the CA step. Steps 3 and 6 are the two reconciliation directions: the world's edits flow into the body (readback), and the body's motion flows into the pixels (transform recovery).

## Determinism and time

- The simulation advances in integer **ticks**. The reaction passes run at lower rates than physics (expressed as ticks-per-second ratios), so heat and fire update every *N*-th tick rather than every tick.
- Randomness is **hash-based**, not stateful: a value is derived from `(seed, tick, x, y)` via a fast integer hash. This makes the world reproducible from a seed and keeps the parallel update free of shared RNG state. The rules in [02](02-cellular-automata.md) and [04](04-reactions.md) draw all their "coin flips" this way.

## Glossary

| Term | Meaning |
|------|---------|
| **Cell / pixel** | One grid atom; one material. Used interchangeably. |
| **Void** | The empty material (index 0); air. A cell is *empty* when its material is void. |
| **Material** | Static descriptor of a substance: physics state plus parameters. |
| **Physics state** | One of *solid, powder, liquid, gas* — selects the movement rule. |
| **Chunk** | 512×512 px residency/persistence block. |
| **Tile** | 32×32 px dirty-tracking / scheduling / collision block. |
| **Dirty rectangle** | Per-tile bounding box of cells that still need simulating; a sleeping tile has none. |
| **Swap** | The atomic CA move: exchange the contents of two cells. |
| **Wake** | Mark cells dirty so they are re-simulated next tick. |
| **Checkerboard phase** | One of four non-adjacent tile subsets updated in parallel ([03](03-parallel-scheduling.md)). |
| **Jitter** | Per-tick offset of the tile grid that hides fixed seams. |
| **Pixel body** | A rigid body backed by a pixel cluster + shape mask + transform. |
| **Blit** | Writing a body's pixels into the world grid. |
| **Readback** | Detecting CA edits to a body's blitted pixels and applying them to the body. |
| **Displacement** | Relocating a world pixel a moving body would overlap. |
| **Shape mask** | Per-body boolean grid: which body-local cells are present. |
| **Contour pipeline** | Marching squares → simplification → triangulation → collider ([05](05-pixel-to-body.md)). |
| **Split** | Re-deriving a body's connected components into separate bodies after pixel loss. |
| **Detonation / blast** | Radial removal of pixels that damages terrain and bodies ([08](08-detonation.md)). |
| **Heat cell** | One sample of the downsampled reaction field ([04](04-reactions.md)). |

## Conventions

**Coordinates.** The Y axis points **up**. World positions are signed integers. A world position $p=(p_x,p_y)$ decomposes into a chunk and a cell-within-chunk by floored division and modulo against the chunk size $C$:

$$\text{chunk} = \left(\left\lfloor \tfrac{p_x}{C} \right\rfloor,\ \left\lfloor \tfrac{p_y}{C} \right\rfloor\right)$$

$$\text{local} = \big(p_x \bmod C,\ p_y \bmod C\big)$$

Floored division (round toward $-\infty$) is required so negative coordinates map correctly: world $x=-1$ lands in chunk $-1$ at local $C-1$, not chunk $0$.

**Row-major indexing.** A cell at local $(x,y)$ in a buffer of width $W$ is at linear index:

$$i = y \cdot W + x$$

**Reference constants.** These are the values the reference implementation uses. They are tunable, but the spec's examples assume them.

| Constant | Value | Notes |
|----------|-------|-------|
| Chunk size $C$ | 512 px | Residency/persistence unit. |
| Tile size $S$ | 32 px | Dirty / scheduling / collision unit. |
| Tiles per chunk | 16×16 = 256 | $C/S$ per edge. |
| Chunk pool | 12 buffers (4×3) | Fixed, pre-allocated, recycled. The *live* resident window is smaller in the reference — see [01](01-world-grid.md). |
| Heat-cell size | 4 px | Reaction field is 4× downsampled. |
| Dirty-rect cooldown | 2 ticks | Frames a tile stays awake after its last activity. |

**Presentation.** Algorithms are numbered steps or short language-agnostic pseudocode. Data structures are field tables. Flows, state machines, and data layouts are Mermaid diagrams. There is no implementation-language code anywhere in the spec; the engine's shape is what transfers, not the syntax of any one host.
