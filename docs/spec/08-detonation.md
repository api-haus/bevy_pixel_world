# 08 — Detonation

A detonation is a single destruction event that reshapes both halves of the engine at once: it carves a cavity out of the [cellular-automaton](00-architecture.md#the-dual-simulation) terrain and, in the same pass, removes the [pixel-body](00-architecture.md#data-model) cells caught in its blast. It is the one mechanism in the spec that crosses the seam between world and bodies in a single operation, and it is built so that it adds no new destruction machinery: it carves grid cells, and the per-tick coupling ([06](06-body-feedback.md)) and splitting ([07](07-splitting.md)) already in place do the rest. This document describes the blast model, how it applies to terrain and to bodies, how removed cells are ejected, and the bomb that triggers a blast.

The original *Noita* talk does not detail explosions; the model here is reconstructed from the reference implementation rather than from the talk.

## The blast model

A blast is described by three quantities and produces removal by *casting rays outward from the center and consuming strength as each ray passes through matter*. The ray model — rather than a radius test or a flood fill — is what lets a dense material shadow the cells behind it, so the result is a ragged cavity shaped by what the blast had to chew through, not a perfect disc.

**Blast parameters** — the description of one detonation.

| Field | Meaning |
|-------|---------|
| `center` | World-space origin of the blast. |
| `strength` | Initial energy carried by each ray. Spent as the ray traverses matter; when it reaches zero the ray stops. |
| `max_radius` | Hard cap on ray length in cells; a ray marches at most this far regardless of remaining strength. |
| `heat_radius` | Radius of the heat injection that accompanies the blast (see [Heat injection](#heat-injection)). |

The per-material quantity the rays read is **blast resistance**: the energy one cell of that material costs a ray to pass through, defined in the material descriptor ([02](02-cellular-automata.md#the-material-model)). High-resistance, dense materials (stone) drain a ray quickly and stop it short; low-resistance materials (water, ash) barely slow it. Void costs nothing and is passed through for free.

### Ray casting and strength accumulation

The blast fires a ring of rays at evenly spaced angles. The number of rays scales with the radius so the ring stays dense enough to leave no gaps at the rim:

$$N_{\text{rays}} = \left\lceil 2\pi \cdot \texttt{max\_radius} \right\rceil$$

Ray $k$ points along angle $\theta_k$ and is sampled at integer steps $s = 0, 1, \ldots, \lfloor\texttt{max\_radius}\rfloor$ outward from the center:

$$\theta_k = \frac{2\pi k}{N_{\text{rays}}}$$

$$\big(x_s,\, y_s\big) = \Big(\,\texttt{center}_x + \operatorname{round}(s\cos\theta_k),\ \ \texttt{center}_y + \operatorname{round}(s\sin\theta_k)\,\Big)$$

Each ray carries a running strength that starts at `strength` and is reduced only by the cells it actually removes. After a ray has removed the cells at sample positions $0, \ldots, s$, with material resistance $r_i$ at each *removed* cell, its remaining strength is:

$$\texttt{remaining}_s = \texttt{strength} - \sum_{i \le s,\ \text{removed}} r_i$$

A ray walks outward one sample at a time and, at each non-void cell it encounters, the caller decides the outcome of the hit:

| Hit outcome | Effect on the cell | Effect on the ray |
|-------------|--------------------|--------------------|
| **Remove** | The cell is replaced by a result pixel (void, or debris — see below) and a cost is subtracted. | `remaining ← remaining − cost`; the ray stops once `remaining ≤ 0`. |
| **Skip** | The cell is left unchanged. | The ray continues at no cost. |
| **Stop** | The cell is left unchanged. | The ray halts immediately. |

A ray also halts when it walks off the resident window into an unloaded chunk, and void cells along its path are skipped without cost (only matter spends strength). Removal therefore continues outward from the center *while strength stays positive*, which is exactly the condition that produces a cavity carved to the depth the material allowed.

```mermaid
flowchart TD
  S["Start ray k at center<br/>remaining ← strength"]
  STEP["Advance to next sample<br/>(s, along θ_k)"]
  BOUND{"s &gt; max_radius<br/>or unloaded chunk?"}
  VOID{"cell is void?"}
  HIT{"hit outcome"}
  REMOVE["replace cell with result pixel<br/>remaining ← remaining − cost"]
  ENERGY{"remaining ≤ 0?"}
  STOP["ray ends"]
  S --> STEP --> BOUND
  BOUND -- yes --> STOP
  BOUND -- no --> VOID
  VOID -- yes --> STEP
  VOID -- no --> HIT
  HIT -- skip --> STEP
  HIT -- stop --> STOP
  HIT -- remove --> REMOVE --> ENERGY
  ENERGY -- yes --> STOP
  ENERGY -- no --> STEP
```

The rays are independent and are marched in parallel; the cell replacements they decide are collected and applied in a single later pass. Because every replacement only carves matter into void or debris, two rays that land on the same cell produce the same result, so overlapping rays — and even several simultaneous blasts batched together — need no ordering between them.

### Heat injection

Alongside carving, a blast deposits heat into the reaction field ([04](04-reactions.md)) over `heat_radius`, which is larger than the carve radius, so an explosion scorches and can ignite a margin of material beyond the cavity it cut. The deposited value falls off smoothly from the center by a parabolic profile of the squared distance $d^2$ within $\texttt{heat\_radius}^2$:

$$\text{heat}(d) = \left(1 - \frac{d^2}{\texttt{heat\_radius}^2}\right) \cdot \text{heat}_{\max}$$

Heat is written into the [heat cells](00-architecture.md#spatial-hierarchy) taking the maximum against any heat already there, and the touched heat cells are marked dirty so the reaction layer propagates them ([04](04-reactions.md)). Heat injection is the blast's only interaction with the reaction layer; combustion and material ignition are owned entirely by doc 04.

## The dual application

The same ray-cast carve, run once, lands on terrain cells and on body cells without distinguishing them — a body's pixels are present in the grid as ordinary cells, flagged as belonging to a body, at the moment the blast runs. The two consequences diverge only in what consumes the destruction afterward.

```mermaid
flowchart TD
  B["Blast: cast rays from center,<br/>carve cells while strength &gt; 0"]
  CARVE["Cells replaced<br/>(void or debris) in the grid"]
  B --> CARVE

  CARVE --> T["Terrain cells"]
  CARVE --> BD["Body-flagged cells"]

  subgraph Terrain["Application to terrain"]
    T --> TW["Wake carved cells &amp; mark tiles dirty"]
    TW --> TCA["CA resimulates exposed material<br/>(doc 02 / 03)"]
    TW --> TCOL["Affected colliders regenerate<br/>(doc 05)"]
  end

  subgraph Bodies["Application to bodies"]
    BD --> RB["Readback sees cells gone<br/>→ clear shape-mask bits (doc 06)"]
    RB --> SPLIT["Disconnected → split into pieces (doc 07)"]
    RB --> BREGEN["Colliders regenerate (doc 05)"]
    SPLIT --> BREGEN
  end
```

### Application to terrain

Where a ray carves a true world cell, the cell is replaced in the grid and that cell is **woken** — marked dirty — so the cellular automaton resimulates it next tick ([02](02-cellular-automata.md), [03](03-parallel-scheduling.md)); newly unsupported powder and liquid at the rim of the cavity then fall and flow on their own. The carve also marks the cell's tile dirty, which is the same signal the collision system watches: the affected tiles' colliders are regenerated in the post-simulation phase ([05](05-pixel-to-body.md)). The blast additionally wakes a ring of cells around the cavity boundary so material just outside the carved region is re-evaluated for collapse, and it marks the touched chunks modified so persistence flushes them. None of this is re-implemented here — detonation only sets the dirty signals; the wake/resimulate and dirty-tile/regenerate mechanisms are owned by docs 02/03 and 05.

### Application to bodies

A body's cells are written into the grid before the CA step and read back after ([06](06-body-feedback.md)); the blast runs in that window, between blit and clear, so the cells it carves out of a body are real grid cells flagged as body-owned. When the blast replaces one of those cells with void or debris, the flag is gone, and the body's **readback** — which compares each cell it blitted against the grid and treats a cell that is now void or no longer body-flagged as destroyed — clears the corresponding bit from the [shape mask](00-architecture.md#data-model) ([06](06-body-feedback.md)). Detonation is therefore a *destruction source* for the doc 06 readback path: it produces exactly the kind of missing-cell condition the body already knows how to absorb, and it re-uses that path rather than editing the shape mask directly.

A single blast can carve a channel straight through a body, leaving two parts joined by nothing. Because the carved cells are gone from the shape mask, the next step in the pipeline re-derives the body's connected components and, finding two, **splits** the body into independent bodies ([07](07-splitting.md)); each resulting piece has its tiles marked dirty and its collider regenerated ([05](05-pixel-to-body.md)). The split algorithm and the collider derivation are owned by docs 07 and 05; detonation's role is only to remove the cells that make the body disconnected.

```text
Before blast — one solid body

    █ █ █ █ █ █ █ █
    █ █ █ █ █ █ █ █
    █ █ █ █ █ █ █ █
    █ █ █ █ █ █ █ █

      │  a ray channel is carved down the middle columns
      ▼

After the carve — channel cells set to void

    █ █ █ · · █ █ █
    █ █ █ · · █ █ █
    █ █ █ · · █ █ █
    █ █ █ · · █ █ █

      │  readback clears those shape-mask bits (doc 06)
      ▼

Readback → split — two connected components remain

    █ █ █     █ █ █
    █ █ █     █ █ █     →   body A  +  body B
    █ █ █     █ █ █         split into two bodies (doc 07),
    █ █ █     █ █ █         each collider regenerated (doc 05)
```

The ordering that makes this work is that, within a single tick's post-CA phase, the blast is applied first and the readback, shape-mask update, split, and collision-invalidation steps run immediately after it, in that order — so a body carved by a blast is detected, split, and queued for collider regeneration in the *same* tick, before its cells are cleared back out of the grid.

## Ejection of removed cells

Removed cells need not simply vanish. The detonation callback replaces each carved cell with a result pixel, and in the reference behavior that result is debris most of the time and void the rest: a hash-driven coin flip ([00 — determinism](00-architecture.md#determinism-and-time)) keyed on the cell's position turns roughly one in ten carved cells into an **ash** powder pixel — flagged solid, dirty, and falling — and the remaining nine into void. The ash falls as ordinary powder once the CA wakes it, so the cavity rim is left dusted with settling debris rather than perfectly clean.

This is distinct from, but complementary to, the body **displacement** path ([06](06-body-feedback.md)): displacement ejects a *world* pixel that a moving body would overlap by relocating it into a nearby freed cell, whereas detonation's ejection is the choice of debris-versus-void for a pixel the blast *destroys*. Both end with loose pixels thrown into the world to be simulated; detonation owns only the destroy-time debris choice and defers the relocation mechanics to doc 06.

## The bomb lifecycle

A bomb is the usual carrier of a blast: it is itself a pixel body, drawn and simulated like any other, that holds the parameters of the blast it will produce and a trigger condition. This section covers the trigger and the blast hand-off only; how a bomb is spawned or authored is out of scope.

**Bomb descriptor** — the blast a body will emit, plus its trigger.

| Field | Meaning |
|-------|---------|
| `damage_threshold` | Fraction of the body's initial cells (0–1) that must be destroyed before it detonates. |
| `blast_radius` | The detonation's `max_radius`. |
| `blast_strength` | The detonation's initial per-ray `strength`. |
| `detonated` | Whether the trigger has fired. Latches once true. |

**Bomb initial state** — the baseline the trigger measures against, captured once.

| Field | Meaning |
|-------|---------|
| `initial_pixels` | Count of present cells in the body's shape mask at the moment the bomb is first seen. |

### Trigger condition

The trigger is **damage-based**: a bomb detonates when a large enough fraction of its body has been destroyed, by any cause the body coupling already handles — burned away, eroded, dug out, or carved by another blast. Capturing `initial_pixels` once, and reading the current shape-mask population each tick, the destroyed fraction is:

$$\text{damage} = \frac{\texttt{initial\_pixels} - \texttt{current\_pixels}}{\texttt{initial\_pixels}}$$

When $\text{damage} \ge \texttt{damage\_threshold}$, the bomb latches `detonated`. Because the measure rides on the shape mask, every destruction mechanism in docs 06/07/08 feeds the trigger uniformly; the bomb needs no special damage channel of its own. A bomb with zero initial cells is inert.

This uniformity depends on *both* of the destruction-detection passes [06](06-body-feedback.md#3--readback--two-destruction-detection-passes-bracketing-the-blit) runs. A bomb eroded by the CA or carved by another blast loses shape-mask cells through the post-CA readback; a bomb dug out by a brush between ticks loses them through the pre-blit erasure pass. Both retire the same shape-mask bits the trigger counts, so a bomb's current-cell count falls — and the threshold is reached — under either destruction source. Were the pre-blit pass omitted, a bomb eroded only by a between-tick brush dig would re-blit its full footprint each tick, its current-cell count would never drop, and it would never detonate from digging.

### Initial-state handling and detonation

```mermaid
flowchart TD
  SPAWN["Bomb body exists"]
  INIT["Capture initial_pixels<br/>from shape mask (once)"]
  TICK["Each tick after the CA step:<br/>recount shape-mask cells"]
  CHK{"damage ≥<br/>threshold?"}
  DET["Latch detonated"]
  BLAST["Apply blast at body center<br/>(radius, strength) — §The blast model"]
  CHAIN["Chain: any other bomb whose<br/>center is within this radius<br/>also latches detonated"]
  DESPAWN["Despawn the bomb body"]
  SPAWN --> INIT --> TICK --> CHK
  CHK -- no --> TICK
  CHK -- yes --> DET --> BLAST --> CHAIN --> DESPAWN
```

The handling proceeds in the order shown:

1. **Capture the baseline.** The first time a bomb body is seen, its present-cell count is recorded as `initial_pixels`; this happens once and is never recomputed, so subsequent destruction is always measured against the original body.
2. **Evaluate the trigger** each tick after the CA step, latching `detonated` when the destroyed fraction crosses the threshold.
3. **Apply the blast.** Every bomb that has latched contributes one set of blast parameters, centered on its body's current world position, with its `blast_radius` and `blast_strength`; all of them are applied together in one batched carve (the dual application above).
4. **Chain-detonate.** After the carve, any not-yet-detonated bomb whose center lies within the radius of a bomb that just detonated is itself latched, so a subsequent tick detonates it — explosions cascade through clustered bombs.
5. **Despawn.** Each detonated bomb body is removed; its blast has already been applied, and its remaining cells are cleared from the grid by the normal body-clear path ([06](06-body-feedback.md)).

## Cross-references

| Concern | Owned by |
|---------|----------|
| Waking cells, CA resimulation of the cavity rim | [02](02-cellular-automata.md), [03](03-parallel-scheduling.md) |
| Heat field, ignition from injected heat | [04](04-reactions.md) |
| Collider regeneration from dirty tiles | [05](05-pixel-to-body.md) |
| Readback, shape-mask clearing, body-clear, displacement relocation | [06](06-body-feedback.md) |
| Re-deriving connected components after pixel loss | [07](07-splitting.md) |
| Spawning bombs, UX, console / editor controls | out of scope |

## Side notes / observations / complaints

- **The blast ignores the body flag, and that is the whole trick — but it depends on a precise schedule placement.** `blast.rs` carves any non-void cell a ray hits and never checks the `PIXEL_BODY` flag; correctness depends on the schedule placing `process_detonations` in the `AfterCATick` chain *before* `readback_pixel_bodies` and *before* the body-clear, while body cells are still resident in the grid (`bodies_plugin.rs:91-105`: `process_detonations` precedes `readback_pixel_bodies` precedes `split_pixel_bodies`). This is an elegant re-use — detonation invents no body-destruction path; it carves grid cells and the post-CA readback ([06](06-body-feedback.md#3--readback--two-destruction-detection-passes-bracketing-the-blit)) absorbs the loss. Two distinct ordering facts hold here, and a re-implementation must preserve both: (1) the blast runs *after* the CA step but *before* the post-CA readback and the clear, so blast-carved body cells are detected this tick rather than next; if a rewrite ran the blast after bodies were cleared, explosions would silently stop affecting bodies while still carving terrain. (2) The post-CA readback is itself only one of two destruction-detection passes; the blast is a destruction source for the post-CA pass specifically, whereas a between-tick brush dig that erodes a bomb is caught by the *pre-blit* pass — both feed the damage trigger, as the trigger-condition section states. I stated fact (1) explicitly in the body-application section because it is invisible from the blast code alone, and deferred fact (2)'s full statement to its canonical home in doc 06.
- **Strength is consumed only by removed cells, not by every cell stepped over.** A ray pays `cost` only on a `Remove` outcome; `Skip` and void cost nothing. The reference callback always returns `Remove` for non-void cells, so in practice every non-void cell pays — but the ray-march infrastructure is more general than the one detonation that uses it (the callback abstraction would let a future effect pass through some materials free). I described the general three-outcome model since the spec drives a rewrite, but a minimal re-implementation that only ever removes is faithful to current behavior.
- **`heat_radius` is set to `4 ×` the blast radius at the call site, not in the blast primitive.** The bomb chooses that ratio; the blast model just consumes whatever `heat_radius` it is handed. I documented the falloff formula but left the 4× as a caller choice rather than a model constant, which matches the code.
- **Chain detonation is center-distance only and one-hop-per-tick.** A neighbor bomb is chained if its center is within the *radius* (not the actual carved extent) of a detonating bomb, and chaining only latches it — the neighbor's own blast fires on a later tick. Tightly clustered bombs therefore cascade over several ticks rather than in one frame. This is fine visually but worth noting as a deliberate non-instantaneous behavior.
- **`DisplacementState` exists but is vestigial here.** The displacement file defines a `previous_transform` tracker, yet the live displacement path in `blit.rs` drives off `LastBlitTransform`/`written_positions` and the clear-then-blit void collection, not `DisplacementState`. I cross-referenced displacement as doc 06's concern and did not lean on that struct; a doc-06 author should confirm whether `DisplacementState` is dead.
