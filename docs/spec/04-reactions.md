# 04 — Reactions (heat & fire)

This is an **optional** layer. The engine simulates and renders a complete world without it ([README](README.md) lists 01–03 and 05–09 as the base); reactions add a thermal model on top of the base cellular automaton, so a material can heat up, ignite, burn, and turn into something else. Everything here sits above the movement rules of [02](02-cellular-automata.md) and the parallel scheduling of [03](03-parallel-scheduling.md); remove it and the falling-sand world is unchanged.

## Why a separate downsampled field

Temperature varies slowly in space — a hot region is hundreds of pixels across, not one — so simulating it at pixel resolution wastes work on a quantity that barely changes cell-to-cell. The reaction layer therefore runs on the **heat cell** defined in [00](00-architecture.md): a $4\times4$-pixel sample, giving a heat grid $4\times$ coarser than the pixel grid along each axis. One heat value covers sixteen pixels.

Each chunk carries the heat field as an **ephemeral buffer**: it is allocated per resident chunk, zeroed when the chunk enters the residency window, and **not persisted** — heat is recomputed from material sources whenever a chunk is resident and discarded when it is paged out. This is the opposite of the pixel grid, which is the saved state of the world.

The field has its **own dirty-tile tracker**, distinct from the pixel dirty rectangles that gate physics in [01](01-world-grid.md). They track different granularities (heat cells vs. pixels) and different activity (thermal change vs. pixel movement); a region can be physically settled while still hot, or cold while pixels are still falling through it. The heat tracker exists so the heat pass skips thermally inactive tiles, exactly as the pixel dirty rects let the CA skip settled tiles — same idea, separate bookkeeping. See [Heat dirty tracking](#heat-dirty-tracking) for its cooldown.

| Granularity | Edge | Per chunk | Role |
|-------------|------|-----------|------|
| Heat cell | 4 px | 128×128 | One temperature sample; the reaction atom. |
| Heat tile | 32 px (8×8 heat cells) | 16×16 | Unit of heat dirty-tracking and skipping. |

The heat tile spans the same 32-px footprint as the pixel tile of [00](00-architecture.md), but it is a separate tracker over the heat grid, not the pixel tile of [01](01-world-grid.md).

## The three passes and their rates

A simulation tick runs up to three passes. Physics runs **every tick**; burning and heat run on **slower clocks**, each expressed as a ticks-per-second (TPS) rate below the physics rate. A pass runs on a given tick only when that tick is a multiple of its interval, where the interval is the physics rate divided by the pass's own rate:

$$\text{interval}_{\text{pass}} = \operatorname{round}\!\left(\frac{\text{TPS}_{\text{physics}}}{\text{TPS}_{\text{pass}}}\right)$$

| Pass | Role | Reference TPS | Interval (ticks) | Scheduling |
|------|------|---------------|------------------|------------|
| Physics | Movement & displacement ([02](02-cellular-automata.md)) | 60 | 1 (every tick) | Checkerboard ([03](03-parallel-scheduling.md)) |
| Burning | Fire spread & combustion effect | 20 | 3 | Checkerboard ([03](03-parallel-scheduling.md)) |
| Heat | Diffusion & ignition check | 3 | 20 | Sequential over the small grid |

Burning **reuses the checkerboard machinery of [03](03-parallel-scheduling.md)** unchanged: it walks the same per-tile phase partition and per-tile dirty bounds, simply running the combustion rule instead of the movement rule. Because burning mutates pixels (igniting a neighbor, transforming a cell), it needs the same non-adjacency guarantee the movement rules need. Heat needs no checkerboard: it runs **sequentially** over the heat grid, which is small ($1/16$ the pixel count), and each heat cell writes only its own value into a scratch buffer (see [Heat diffusion](#heat-diffusion)), so there is no write-conflict to schedule around.

```mermaid
flowchart TD
  T["Simulation tick t"] --> P["Physics pass<br/>every tick · checkerboard"]
  P --> Bq{"t mod 3 == 0?"}
  Bq -- yes --> B["Burning pass<br/>checkerboard (doc 03)<br/>spread fire · apply on-burn effect"]
  Bq -- no --> Hq
  B --> Hq{"t mod 20 == 0?"}
  Hq -- yes --> H1["Heat diffusion<br/>sequential, downsampled grid"]
  H1 --> H2["Ignition check<br/>heat ≥ threshold ⇒ set BURNING"]
  Hq -- no --> Done["tick complete"]
  H2 --> Done
```

The intervals 3 and 20 are the reference rates (physics 60, burning 20, heat 3 TPS); they are tunable, but the relationship — physics fastest, then burning, then heat — is fixed, because heat is the slowest-changing field and physics the fastest.

## Heat

### Sources

Heat enters the field from the pixels themselves. Within each heat cell's $4\times4$ pixel footprint, every non-void pixel contributes:

- its material's **base temperature** — a static per-material emission (a cold material emits zero, a permanently hot one emits a constant), and
- a fixed **burning bonus** if the pixel currently carries the *burning* state, so an active fire keeps its own cell hot and feeds the diffusion outward.

The cell's **source heat** is the sum of these contributions over its sixteen pixels. The pass also counts how many of the sixteen are non-void (its *solid count*) for the cooling rule below.

### Heat diffusion

Each active heat cell relaxes toward the average of its four cardinal neighbours, scaled by a cooling factor below $1$ so the field bleeds energy every step, and is then clamped so the source can only ever *raise* the result. Let $h$ be the cell's current heat, $\bar n$ the mean heat of its present cardinal neighbours (neighbours across a chunk boundary are sampled from the adjacent chunk's heat field; missing chunks are skipped), $k\in(0,1)$ the cooling factor, and $s$ the source heat from above. The diffused value is:

$$d = \left\lfloor \frac{h + \bar n}{2}\cdot k \right\rfloor$$

The new heat is the source floor combined with diffusion, clamped to the byte range:

$$h' = \min\big(255,\ \max(s,\, d)\big)$$

Taking $\max(s, d)$ makes a material's base temperature a **floor** it always re-establishes — a hot source never cools below its own emission — while everything above that floor diffuses and decays. Heat sitting in **air** (a cell with zero solid pixels) decays far faster: the cooling factor is applied repeatedly there ($k$ raised to a higher power), so heat does not linger in empty space and fire fronts stay sharp instead of smearing through the void.

Diffusion reads neighbours and writes self, which would be a read-after-write hazard if done in place; the pass writes new values into a **per-chunk scratch buffer** and copies them back after the whole chunk is processed. This single-buffering-around-a-scratch is why heat needs no checkerboard, unlike the in-place pixel swaps of [03](03-parallel-scheduling.md).

### Heat dirty tracking

The heat tracker mirrors the sleep/wake idea of the pixel dirty rects ([01](01-world-grid.md)) at heat-tile granularity, with a **cooldown count** instead of a bounding box. The mechanism:

- A heat tile is marked **active** with a fresh cooldown whenever something thermal touches it: a newly burning pixel, a freshly ignited pixel, or a heat cell that still holds heat after diffusion. Marking a tile also marks its cardinal neighbours when the touched cell sits on a tile edge, so diffusion can cross the seam.
- After each heat pass, every active tile's cooldown **decrements**; a tile whose cooldown reaches zero goes **inactive** and is skipped on subsequent passes.
- Only active tiles are visited by diffusion and ignition. A region that has cooled to nothing and stopped burning therefore costs nothing until something reheats it.

The cooldown (a few passes; the reference uses four) lets a tile that briefly reads zero — a transient gap between source emissions — stay awake long enough to avoid flicker, the same reason the pixel dirty rect ([01](01-world-grid.md)) keeps a tile awake for a couple of frames past its last activity.

## Ignition

After diffusion, the heat pass checks every pixel in each active tile against its material's **ignition threshold** (a per-material heat level; zero means non-flammable). A pixel ignites when the heat at its position has reached that threshold and it is not already burning. With $H(x,y)$ the heat of the cell covering pixel $(x,y)$, $\tau_m$ the ignition threshold of the pixel's material $m$, and $b$ its current burning state:

$$\text{ignite} \iff \tau_m > 0 \ \wedge\ H(x,y) \ge \tau_m \ \wedge\ \lnot b$$

Ignition sets the pixel's **burning state** (and wakes it) — it does not consume or transform the pixel. From that point the burning pass ([Combustion propagation](#combustion-propagation)) owns the pixel's fate, and the burning bonus the pixel now emits ([Sources](#sources)) keeps its heat cell hot.

## Combustion propagation

The burning pass visits each burning pixel (within the checkerboard tile bounds of [03](03-parallel-scheduling.md)) and does two independent things: it may **consume** the pixel via its material's on-burn effect, and it may **spread** to flammable neighbours.

**Consumption — the on-burn effect.** Each burning pixel rolls per tick against an *ash chance* (below). On success its material's on-burn effect fires, which is one of:

| Effect | Result |
|--------|--------|
| **Destroy** | The pixel becomes void — the material burns away to nothing. |
| **Transform**$(m')$ | The pixel becomes material $m'$ (e.g. wood → ash), inheriting a fresh shaded colour. |
| **Resist** | No change — the material does not combust even while flagged. |

A pixel that is consumed this tick does not also spread; consumption ends its turn.

**Spread.** A pixel that was not consumed attempts to ignite each of its four cardinal neighbours independently. A neighbour catches when an independent per-tick roll succeeds **and** the neighbour is a non-void, not-already-burning, flammable material (ignition threshold above zero). Catching sets that neighbour's burning state and marks its heat tile active, so the heat field keeps following the fire. Spread here is the direct flammable-to-flammable path; the heat field is the *indirect* path, by which a fire heats a nearby cell over the threshold and [ignition](#ignition) sets it alight. Both routes coexist.

A burning pixel emits the burning bonus into its heat cell ([Sources](#sources)) for as long as it burns, so combustion and the heat field are mutually reinforcing: fire raises heat, heat ignites more fuel.

### Per-tick probability conversion

The configuration expresses combustion in **tick-rate-independent** real-time terms — a spread *rate* (expected ignitions per second per burning pixel) and a burn *duration* (mean seconds to consume) — so behaviour stays constant if the burning TPS is retuned. Each is converted to a per-tick probability at runtime using the burning pass's TPS.

Spread rate $r$ (ignitions per second) is divided across the four cardinal neighbours and the per-second-to-per-tick factor, giving each neighbour's per-tick catch probability:

$$p_{\text{spread}} = \min\!\left(1,\ \frac{r}{N\cdot \text{TPS}_{\text{burning}}}\right),\qquad N = 4$$

Burn duration $\bar t$ (mean seconds alight) is treated as a Poisson process whose per-tick consumption probability is the reciprocal of the expected number of ticks alive:

$$p_{\text{ash}} = \min\!\left(1,\ \frac{1}{\bar t\cdot \text{TPS}_{\text{burning}}}\right)$$

Both clamp to $1$ so a slow tick rate cannot produce a probability above certainty. Each roll is drawn from the hash-based randomness of [00](00-architecture.md) keyed by seed, tick, and position, keeping the parallel burning pass free of shared RNG state and the whole reaction reproducible from the seed.

## The feedback into movement

A **Transform** effect is the seam back into the cellular automaton. Changing a cell's material can change its **physics state**: a burning *solid* (wood) that transforms into a *powder* (ash) is no longer fixed in place, so under the movement rules of [02](02-cellular-automata.md) it begins to fall and pile the moment physics next runs. This is why fire **reshapes terrain** — a burning wooden structure does not merely vanish, it collapses into drifting ash.

The coupling is made to happen by **waking** the affected cells: every transform, destroy, ignition, and spread marks its pixel dirty in the **physics** dirty rects of [01](01-world-grid.md) (not just the heat tracker). Without that wake the changed cell would sit in a settled tile that physics skips, and the new powder would never fall. With it, the next physics tick sees a dirty tile and re-simulates the column.

```mermaid
stateDiagram-v2
  [*] --> Inert : flammable pixel at rest
  Inert --> Heating : nearby source raises heat cell
  Heating --> Inert : heat decays below threshold
  Heating --> Burning : heat ≥ ignition_threshold (ignition)
  Inert --> Burning : burning neighbour spreads fire
  Burning --> Burning : emits heat · attempts spread each burning tick
  Burning --> Ash : on-burn Transform (powder) → wakes physics → falls
  Burning --> Void : on-burn Destroy
  Ash --> [*]
  Void --> [*]
```

The destroy path needs the same wake for a different reason: removing a cell can unsupport the material above it, which must fall — so destroyed cells are woken too, and physics handles the collapse.

## Built-in flammable materials

Of the reference materials, only **wood** is flammable; the rest have ignition threshold zero and never catch. The product of combustion, **ash**, is itself a powder and non-flammable, so a fire burns to ash and stops.

| Material | Physics state | Flammable | On-burn effect | Becomes |
|----------|---------------|-----------|----------------|---------|
| Void | gas (air) | no | — | — |
| Soil | powder | no | — | — |
| Stone | solid | no | — | — |
| Sand | powder | no | — | — |
| Water | liquid | no | — | — |
| **Wood** | solid | **yes** (threshold > 0) | Transform | **Ash** |
| Ash | powder | no | — | — |

Wood → ash is the canonical loop: a solid catches when its heat reaches the threshold, burns for a mean duration while heating its neighbours, then transforms into a powder that falls — the [feedback into movement](#the-feedback-into-movement) closing the cycle. A re-implementation adds flammable behaviour purely by giving a material a non-zero ignition threshold and an on-burn effect; no new code path is required.

## Side notes / observations / complaints

- **The per-material on-burn chance is dead.** Each material's on-burn effect carries a per-tick chance field, but the burning pass ignores it and rolls every consumption against the single global ash chance derived from `burn_duration_secs`. The per-material number (wood's `0.005`) is plumbed through config and serialization yet never read at the decision point. Either the global duration should be per-material, or the field should be removed; as written it is a confusing no-op that suggests per-material burn speed when there is none. I described the *effective* behaviour (global ash chance) in the spec and omitted the dead field on purpose.
- **Heat is not symmetric with the rest of the dual model.** The heat field is ephemeral and recomputed from sources, which is clean, but it means a chunk paged out mid-fire loses all in-flight heat and re-derives only the base-temperature floor on reload — a fire crossing the residency boundary will not carry its heat across. Probably fine for the intended scale, but worth noting as designed-out behaviour rather than a bug.
- **Two thresholds gate the same event.** A pixel can start burning either by the heat pass (`heat ≥ ignition_threshold`) or by direct spread (neighbour roll + `ignition_threshold > 0`), and the spread path does **not** consult the local heat — a cold flammable pixel next to a burning one can catch purely on the spread roll. That is intentional (fire propagates along fuel without needing the slow heat field to catch up), but it means `ignition_threshold` does double duty as both a heat gate and a boolean "is flammable" flag. A material with a very high threshold is still trivially spread-flammable.
- The heat-tile cooldown constant (four passes) lives next to the chunk's heat buffer, separate from the pixel dirty-rect cooldown (two frames, in [00](00-architecture.md)'s constants table). I kept the spec's wording loose ("a few passes") to avoid pinning a number that is clearly a free tuning knob.
