# 10 — Data model: structures, schemas & memory

This document is the implementation-contract layer beneath the algorithm documents. Documents [00](00-architecture.md)–[09](09-rendering.md) own *what the structures mean* and *what the algorithms do*; this document owns their **formal schema** (field, abstract type, size, invariant), their **memory characteristics** (cardinality, contiguity, hot/cold, lifetime), their **ownership graph**, their **allocation and recycling strategy**, and the value, reference, and ownership semantics those characteristics imply. It does not restate the prose field tables those documents already give; where a field's *meaning* lives elsewhere, this document cites the home and records only the type, size, and invariant.

The structures below are the **reference's** data layout — one concrete point in a static design space, given concretely because an implementor needs a starting point. The engine is shipped as a source library, and a game compounds its own static, compile-time set of per-cell layers on it; which of each structure's facts are invariant and which are the reference's movable choice is the subject of [The data-layer architecture](#the-data-layer-architecture-a-static-extension-problemspace) below.

The organizing principle is the separation of **hot inner-loop data** from **cold configurable seams**, carried throughout this document and its companion [11 — Interfaces](11-interfaces.md). Hot data — the cell grid, the material lookup, the per-cell swap, the cross-chunk view — is touched millions of times per tick, so it is plain contiguous structs with direct, statically-dispatched access in every language; a virtual call on the per-cell path is a performance bug. Cold seams — the rigid-body solver, the contour mesher, the allocator, the upload sink, the page store — are touched rarely or per-body and are the genuine plug-points. This document classifies every structure on that axis; [11](11-interfaces.md) classifies every operation.

Types are given in abstract scalar notation: `u8`, `u16`, `u32`, `i32`, `i64`, `f32`, `bool`, byte counts, *opaque id*, *index*, *handle*, *pose*. These are descriptions of size and meaning, not a host language's type names.

## Abstract type vocabulary

The schemas below use a fixed set of abstract types so every structure is described in one consistent vocabulary.

| Abstract type | Meaning | Width |
|---------------|---------|-------|
| `u8`, `u16`, `u32`, `u64` | Unsigned integer. | 1 / 2 / 4 / 8 bytes |
| `i32`, `i64` | Signed integer. | 4 / 8 bytes |
| `f32` | IEEE-754 single-precision float. | 4 bytes |
| `bool` | One-byte boolean (a *bit* only inside a bitset). | 1 byte |
| *material id* | Index into the material registry; a `u8`. Value `0` is void. | 1 byte |
| *color index* | Palette shade index; a `u8`. | 1 byte |
| *flag set* | A `u8` bitfield (see [the cell flag set](#the-cell-flag-set)). | 1 byte |
| *opaque id* | A stable identity handle whose bits the holder does not interpret (body id, slot index). | 8 bytes (body id), arch (slot index) |
| *pose* | A 2D rigid transform — translation plus rotation — owned by the solver. | solver-defined |
| *index* | A non-owning position into a contiguous buffer. | arch word |
| *handle* | A non-owning, possibly generational, reference to a pooled resource. | impl-defined |

The reference spatial constants ([00](00-architecture.md#conventions)) that size these structures: chunk size $C = 512$, tile size $S = 32$, tiles-per-chunk edge $C/S = 16$ (so $256$ tiles per chunk), heat-cell size $4$, heat-grid edge $C/4 = 128$, pool size $12$.

## The data-layer architecture (a static extension problemspace)

This engine is shipped to game developers as a source-code library, and a game is built on it by compounding a **static, compile-time data layout**: the set of per-cell data layers, each layer's format, and each layer's resolution are chosen when the game is built and compiled in, not reconfigured at runtime. The structures in the rest of this document — the cell, the surface, the chunk overlays — are the *reference's* layout, one point in this space, given concretely because an implementor needs something concrete to build first. A game with different needs will choose differently; this section frames the space those choices live in.

**The invariants — what every layout must satisfy.**

- A cell is a **co-indexed point across one or more layers.** Each layer is a plane indexed by world position, and a pixel's data is the tuple of its layers' values at that position. Layers are held in correspondence by position, not by being fields of a single struct.
- There is **one mandatory layer, the behavioural basis** — the material ([02](02-cellular-automata.md)), the discriminant the movement and reaction rules run on. Every layout includes it and the rules are defined against it; a cell is *empty* exactly when its material is void.
- **A layer may take any data format and any resolution.** A layer carries whatever its purpose needs — a byte index, a wider integer, a packed sub-field, a scalar — and lives at 1:1 with pixels or at any coarser resolution. A coarser layer is co-indexed by integer downscaling: a pixel at world position $p$ maps to the layer cell $\lfloor p / L \rfloor$ for that layer's cell size $L$. The **heat field** is the worked precedent — a layer at $4\times$ coarser resolution with its own dirty tracker and its own pass cadence ([04](04-reactions.md)).

**The design space — the developer's static choice, decided by the factors.**

The movable decisions are which layers exist, each layer's format and width, each layer's resolution, and how layers are grouped into physical arrays. The factors that decide where any one layer lives, stated once as the developer's toolkit:

- **Co-access set** — which passes read the layer, and which other layers they read in the same loop. Group co-read layers into one array; keep layers read by disjoint passes apart. The material layer is the hard case, because both the simulation and the renderer read it.
- **Write cadence** — per-tick churn versus occasional versus written-once-at-seed. A high-churn simulation layer sharing storage with rendered or persisted data forces needless re-reads and re-uploads.
- **Output-path membership** — whether the renderer samples the layer. Visualised layers want to reach the renderer together; a simulation-only layer carried into the render buffer is wasted bandwidth every frame.
- **Width and growth** — whether the layer's format will outgrow its width. A growth that would break a packed group is the signal to give the layer its own plane.
- **Spatial resolution** — 1:1 or coarser. A sub-resolution layer cannot live in a per-pixel group at all; it must be its own plane.
- **Optionality and sparsity** — present on every pixel always, or only sometimes. An optional layer wants its own lazily-allocated or absent plane, so the common case pays nothing for it.
- **Lifetime** — persisted, ephemeral, or transient-per-tick. Layers with independent persistence belong in independent planes.
- **Role class** — behavioural basis, presentational, or transient control. The basis is the stable spine; the rest is movable periphery.

The physical realization of these choices is the array-of-structs versus structure-of-arrays versus grouped (structure-of-arrays-of-structs) decision. It is measured against the per-tick simulation cost and the per-frame render cost together, not chosen a priori: a layout that co-locates everything the renderer samples is good for the upload and bad for the simulation's per-cell churn, and the balance depends on the game's actual layers.

**Deliberately not dynamic — the negative space.**

Layer layout is open at *compile time* and frozen at runtime. **Fully dynamic, runtime layer layouting is excluded by design.** A shipped game's layout is fixed when it is built, so reconfiguring which layers exist or their formats at runtime would buy the game nothing and would turn every per-cell layer access from a compiled, inlined plane index into a dynamic lookup on the hottest path in the engine. The library's extensibility is *static*: a developer compounds their layout in source and compiles it; the engine carries no runtime layer registry. The reference today provides the static-layering *mechanism* — the heat field is a separate, sub-resolution, independently-tracked, independently-paced layer — but not yet a general facility for declaring layers or for the binding below; those are the known improvement scope, not a different design.

**The open sub-problem — binding layer groups to render buffers.**

How a chosen layout reaches the renderer is a separate, open question, because it depends on the layout and the game's visual model: which layers are interleaved into the sampled texel, which become separate texture planes, and how a sub-resolution layer is sampled and upscaled in the shader. The reference solves *one* instance — it uploads its single packed cell as one four-channel texel and resolves material and colour through a palette lookup ([09](09-rendering.md)) — but a richer layout needs a binding step, mapping its visualised layers to render buffers, that the engine does not yet generalise. The deciding factors are the same co-access, resolution, and width considerations as above, now applied to the upload. This is **open, not unsolved**: a given game solves it for its own layout; the general mechanism is improvement scope.

## The cell

The reference's cell is one concrete point in the [data-layer design space](#the-data-layer-architecture-a-static-extension-problemspace) above: an all-1:1-resolution layout that packs four per-pixel layers into one struct. It exists in the millions, so its byte layout is the most performance-sensitive structure in the reference; a game that chooses a different set of layers — a wider colour, a separate decal layer, no stored damage — will lay them out differently. The four-byte packing is given concretely because an implementor needs a starting point. The fields' meanings are owned by [00 — Data model](00-architecture.md#data-model); the schema here fixes the reference's types and packing.

| Offset | Field | Abstract type | Range | Invariant / meaning |
|-------:|-------|---------------|-------|---------------------|
| 0 | `material` | *material id* (`u8`) | $0\ldots255$ | Index into the material registry; `0` is void. A cell is *empty* iff `material == 0`. |
| 1 | `color` | *color index* (`u8`) | $0\ldots255$ | Per-cell shade index into the material's 8-entry gradient ([09](09-rendering.md)). |
| 2 | `damage` | `u8` | $0\ldots255$ | Accumulated erosion; carried in the texel but not read by the base shader. |
| 3 | `flags` | *flag set* (`u8`) | bitfield | The cell flag set below. |

The four fields are four single bytes with no padding, so the cell is exactly **4 bytes**, and the byte layout is the field order above:

$$\text{sizeof(cell)} = 1 + 1 + 1 + 1 = 4 \text{ bytes}$$

Within the reference's layout, the four-byte packing is a hard *internal* contract: the chunk's cell buffer is uploaded to the GPU verbatim as a four-channel 8-bit integer texture ([09](09-rendering.md#the-index-texture-color-model)), so the in-memory layout *is* the texel layout, the field order *is* the texture's channel order, and the same bytes are the save format. An implementor reproducing *this* layout must keep the four bytes contiguous in `material, color, damage, flags` order with no reordering or padding, or that upload and that save-format break. This tight coupling is exactly what makes the layout a choice rather than a law: the moment a game widens colour past a byte or pulls the simulation-only flags out of the rendered data, the verbatim-texel upload no longer applies and the [layer-to-render-buffer binding](#the-data-layer-architecture-a-static-extension-problemspace) must be solved afresh for the new layout. The packing binds *given* the reference's layout; the layout is the movable thing.

### The cell flag set

`flags` is a `u8` bitfield. The bit assignments are a contract because they are serialized to disk and uploaded to the GPU. Only two bits are load-bearing to the algorithms in the reference; the rest are reserved (see *Side notes*).

| Bit | Name | Read/written by |
|----:|------|-----------------|
| 0 | `DIRTY` | World grid / scheduling — cell needs simulating this tick ([01](01-world-grid.md)). |
| 1 | `SOLID` | Marks solid-or-powder; largely vestigial to the movement rules (see [02 side notes](02-cellular-automata.md#side-notes--observations--complaints)). |
| 2 | `FALLING` | Reserved; never set or read by the movement code. |
| 3 | `BURNING` | Reserved for future use. |
| 4 | `WET` | Reserved for future use. |
| 5 | `PIXEL_BODY` | The seam bit: this grid cell is a body's pixel blitted in ([06](06-body-feedback.md)). |
| 6–7 | — | Unused. |

Bit 5, `PIXEL_BODY`, is the seam between the two halves of the engine: it marks grid cells that are currently a body's pixels blitted in, so the CA, the collision pass, and the readback can treat them specially. It is the single most consulted flag on the body path.

**Memory characteristics.** Cardinality: $C^2 = 262{,}144$ cells per chunk, times the resident chunk count — on the order of $10^6$–$10^7$ live cells. Contiguity: cells live in one row-major buffer per chunk and must be contiguous for cache behaviour and verbatim GPU upload. Hot/cold: the hottest data in the engine; accessed by direct indexed load/store on the swap path, never through an accessor that could fail to inline. Alignment: 1-byte alignment, 4-byte size, no padding. Lifetime: a cell has no independent lifetime — it lives and dies with its chunk buffer and is never individually allocated.

## The 2D surface (cell buffer)

The surface is the generic row-major 2D buffer that backs both a chunk's cells and a pixel body's local grid. Its representation is owned here; its row-major indexing convention is [00](00-architecture.md#conventions).

| Field | Abstract type | Size | Invariant / meaning |
|-------|---------------|------|---------------------|
| `data` | owned contiguous array of element `T` | `width × height × sizeof(T)` | The cells, row-major: element $(x,y)$ at linear index $y \cdot \text{width} + x$. Row $0$ is the bottom (Y-up). |
| `width` | `u32` | 4 bytes | Buffer width in elements. |
| `height` | `u32` | 4 bytes | Buffer height in elements. |

The surface is generic over the element type: the simulation grid is a surface of *cell*, and the same buffer type with an RGBA element backs GPU-upload examples. For a chunk the element is the 4-byte cell and the dimensions are $C \times C$, so a chunk surface is

$$C^2 \cdot 4 = 512^2 \cdot 4 = 1{,}048{,}576 \text{ bytes} = 1 \text{ MiB}.$$

**Memory characteristics.** Cardinality: one per chunk (pool-sized, so a fixed small count of large buffers) plus one small one per pixel body. Contiguity: the defining property — a single heap block, never a vector-of-rows. Hot/cold: hot; indexed directly on the swap path. Lifetime: a chunk's surface is allocated once when the pool is built and reused forever (the buffer never reallocates, only its contents are overwritten on recycle); a body's surface lives as long as the body. The whole-buffer byte view is what the upload sink and the save path consume.

## The material and the material registry

A material is the static descriptor a cell's `material` id selects; the registry is the array of them. The field semantics are owned by [02 — The material model](02-cellular-automata.md#the-material-model); the schema here fixes types and the registry's shape.

| Field | Abstract type | Read by |
|-------|---------------|---------|
| `name` | static string | tooling |
| `palette` | array of 8 RGBA (`8 × 4` bytes) | rendering ([09](09-rendering.md)) |
| `state` | physics-state enum (*solid / powder / liquid / gas*) | movement rule ([02](02-cellular-automata.md)) |
| `density` | `u8` | density predicate ([02](02-cellular-automata.md#displacement-by-density)) |
| `dispersion` | `u8` | liquid lateral gate ([02](02-cellular-automata.md)) |
| `air_resistance` | `u8` | skip-tick gate ([02](02-cellular-automata.md)) |
| `air_drift` | `u8` | sideways-drift gate ([02](02-cellular-automata.md)) |
| `ignition_threshold` | `u8` | reactions ([04](04-reactions.md)) |
| `base_temperature` | `u8` | reactions ([04](04-reactions.md)) |
| `effects.on_burn` | optional (effect, `f32` chance) | reactions ([04](04-reactions.md)) |
| `effects.blast_resistance` | `f32` | detonation ([08](08-detonation.md)) |

The registry is a **flat array of materials indexed by the cell's `material` id**: lookup is `registry[id]`, an array index, never a hash or a virtual dispatch. This is the central hot-vs-cold subtlety of the registry — it is *built* once from config (a cold, allocating, string-resolving operation) and thereafter *read* on the per-cell hot path as a bare indexed load. The two roles must not be conflated: the build may allocate and parse; the read must inline to an array index. The registry holds up to 32 materials before the packed palette texture is full ($256 / 8$ slots; [09](09-rendering.md#the-depth-gradient-palette)).

**Memory characteristics.** Cardinality: one registry; a handful of materials (7 built-in, ≤32 by the palette bound). Contiguity: the entries are contiguous so the id-to-descriptor read is a single indexed load. Hot/cold: the descriptor *read* is hot (every cell, every tick reads its material's `state` and `density`); the registry *construction* is cold (once at load). Lifetime: long-lived — built at startup, immutable thereafter; a re-implementation may treat it as effectively static for the session.

## The chunk

A chunk is the $C \times C$ residency-and-persistence unit. Its cell buffer plus the coarser per-tile and per-chunk overlays are owned by [01 — The chunk](01-world-grid.md#the-chunk-and-its-cell-buffer); the schema here fixes types and sizes.

| Field | Abstract type | Size | Invariant / meaning |
|-------|---------------|------|---------------------|
| `pixels` | surface of *cell*, $C \times C$ | 1 MiB | The per-cell data; the canonical home of every pixel. |
| `pos` | optional *chunk position* (`i32 × 2`) | 8 bytes + tag | World position when resident; *absent* in the pool. The optionality **is** the residency bit. |
| `tile_dirty_rects` | array of *tile dirty rect*, length $256$ | $256 \times$ sizeof | One [dirty rect](#the-tile-dirty-rectangle) per tile; drives CA scheduling. |
| `tile_collision_dirty` | array of `bool`, length $256$ | 256 bytes | One collision-dirty flag per tile; drives mesh regeneration ([05](05-pixel-to-body.md)). |
| `from_persistence` | `bool` | 1 byte | Whether pixels were loaded from disk rather than seeded. |
| `heat` | array of `u8`, length $128^2$ | 16 KiB | Downsampled reaction field, $4\times$ coarser; ephemeral, not persisted ([04](04-reactions.md)). |
| `heat_dirty` | *heat dirty tracker* | see [below](#the-heat-field-and-its-dirty-tracker) | The heat field's own activity tracker; owned by [04](04-reactions.md). |

The per-tile arrays are indexed at tile granularity by the same row-major formula: tile $(t_x, t_y)$ within a chunk is at array index $t_y \cdot 16 + t_x$.

**Memory characteristics.** Cardinality: pool-sized — exactly the pool count ($12$) of chunks exist, ever. Contiguity: the cell buffer is contiguous; the overlay arrays are contiguous; the chunk struct itself bundles them but need not be contiguous with its buffers. Hot/cold: mixed — the `pixels` buffer is hot, the overlays are warm (touched per active tile, not per cell), `pos`/`from_persistence` are cold bookkeeping. Lifetime: a chunk is allocated once when the pool is constructed and lives for the whole session; recycling reassigns its position and clears its contents but never frees it.

## The tile dirty rectangle

Each tile carries a dirty rectangle: the tile-local bounding box of cells still needing simulation, plus a two-frame cooldown. The two-box state machine and its `expand`/`tick`/`read` operations are owned by [01 — The dirty rectangle](01-world-grid.md#the-dirty-rectangle); the schema here fixes types.

A tile-local bounding box is four `u8` coordinates in $[0, S)$:

| Field | Abstract type | Range | Meaning |
|-------|---------------|-------|---------|
| `min_x`, `min_y` | `u8` | $0\ldots31$ | Lower corner, tile-local. |
| `max_x`, `max_y` | `u8` | $0\ldots31$ | Upper corner, tile-local. |

The dirty rect bundles two optional boxes and a cooldown counter:

| Field | Abstract type | Meaning |
|-------|---------------|---------|
| `next` | optional bounding box | Box accumulated this tick, to be simulated next tick. *Absent* when nothing was touched. |
| `current` | optional bounding box | Box simulated this tick. *Absent* when asleep. |
| `cooldown` | `u8` | Ticks of life remaining: $2$ = awake, $1$ = cooling, $0$ = asleep. |

The "optional box" is the load-bearing shape here: `next` and `current` are each *a box or nothing*, and "nothing" is a distinct state, not a sentinel box. A re-implementation must represent absence faithfully (a tagged optional, not e.g. an all-zero box, which is a legitimate one-cell box at the corner).

**Memory characteristics.** Cardinality: $256$ per chunk, so $256 \times 12$ live. Contiguity: stored in one flat per-chunk array. Hot/cold: warm — read once per active tile per tick to get the iteration bounds, not per cell. Lifetime: lives with the chunk; reset to empty on recycle.

## The heat field and its dirty tracker

The heat field is the downsampled reaction grid; its tracker is a separate per-tile activity structure. Both are owned by [04 — Reactions](04-reactions.md); the schema here records only what the chunk holds, because doc 10 formalizes every chunk member.

The **heat field** is a flat `u8` array of $128 \times 128 = 16{,}384$ cells ($4\times$ downsampled from the $512^2$ pixels), one temperature byte per heat cell. It is ephemeral — zeroed on recycle and never persisted.

The **heat dirty tracker** is a per-tile activity structure over a $16 \times 16$ heat-tile grid (each heat tile covering $8 \times 8$ heat cells $= 32 \times 32$ pixels), distinct from the pixel dirty rectangle:

| Field | Abstract type | Size | Meaning |
|-------|---------------|------|---------|
| `active` | bitset of $256$ bits (`4 × u64`) | 32 bytes | One bit per heat tile: set iff active this frame. Bit index $= t_y \cdot 16 + t_x$. |
| `cooldown` | array of `u8`, length $256$ | 256 bytes | Per-tile frames-until-sleep; the heat cooldown is **4 ticks** (the pixel cooldown is 2). |

The heat tracker is a different shape from the pixel dirty rectangle — a 256-bit bitmask plus a per-tile cooldown byte array, versus a bounding box with a cooldown — even though the two grids coincide at $32$ px. The numeric coincidence is not load-bearing; the trackers are independent (see [01 side notes](01-world-grid.md#side-notes--observations--complaints)).

**Memory characteristics.** Cardinality: one heat field and one tracker per chunk. Contiguity: both flat arrays. Hot/cold: warm; the field is swept only over active heat tiles at the reaction cadence ([04](04-reactions.md)), not every tick. Lifetime: lives with the chunk; the field is transient (zeroed on recycle, not saved), the tracker resets to empty on recycle.

## The chunk pool and its slots

Only a small window of chunks is resident; a fixed-size pool holds them and recycles their buffers. The residency state machine and the acquire/release/reset lifecycle are owned by [01 — The residency window and the chunk pool](01-world-grid.md#the-residency-window-and-the-chunk-pool); the schema here fixes the pool and slot structures.

The **pool** is the fixed recycled arena:

| Field | Abstract type | Size | Invariant / meaning |
|-------|---------------|------|---------------------|
| `slots` | array of *slot*, length = pool size | $12 \times$ sizeof(slot) | Pre-allocated, never resized. A slot's index is its stable identity. |
| `active` | map from *chunk position* → *slot index* | small | Resolves a resident chunk position to its slot. Holds at most pool-size entries. |

A **slot** owns one chunk buffer for its whole life plus the residency bookkeeping:

| Field | Abstract type | Invariant / meaning |
|-------|---------------|---------------------|
| `chunk` | a *chunk* (owned, embedded) | The pre-allocated buffer this slot owns for its life. Reused across positions; never freed while the pool lives. |
| `lifecycle` | lifecycle enum (*in-pool / loading / seeding / active*) | The slot's state in the residency machine; simulation skips any slot not *active*. |
| `pos` | optional *chunk position* | World position while resident; *absent* in the pool. |
| `dirty` | `bool` | Whether the chunk's cells differ from the uploaded GPU texture (drives upload). |
| `modified` | `bool` | Whether the cells were edited since last persist; gates whether release must save. |
| `persisted` | `bool` | Whether the chunk was saved since its last modification. |
| `entity`, `texture`, `material` | optional *handles* | Render-side handles for the chunk's quad and textures; reused across recycles. |

The `active` map is the indirection that decouples a chunk's *storage location* (a stable slot index that never moves) from the *world position* currently assigned to it. Because the buffers never reallocate, streaming the window is reassigning positions to existing slots, not allocating and freeing memory.

**Memory characteristics.** Cardinality: one pool; exactly pool-size slots. Contiguity: the slot array is contiguous; the `active` map is a small associative structure. Hot/cold: cold — the pool is touched at streaming granularity (when the window moves), not per tick; `get_two_mut`-style disjoint slot access is the only warm path, used to build the cross-chunk view. Lifetime: the pool and all its slots and chunk buffers are allocated once at world construction and live for the session; this is the canonical "no per-frame heap allocation" structure.

## The pixel body and its shape mask

A pixel body is a rigid body backed by a small pixel cluster. Its data model and the per-tick reconciliation are owned by [06 — The pixel-body data model](06-body-feedback.md#the-pixel-body-data-model); the schema here fixes types and the per-tick bookkeeping records.

| Field | Abstract type | Size | Invariant / meaning |
|-------|---------------|------|---------------------|
| `surface` | surface of *cell*, $W \times H$ | $W H \cdot 4$ bytes | Body-local appearance and material. |
| `shape_mask` | array of `bool`, length $W \times H$, row-major | $W H$ bytes | Which body-local cells are present. Parallel to `surface`; the single source of truth for "is this body cell here?". |
| `origin` | `i32 × 2` | 8 bytes | Offset from the transform origin to the grid's $(0,0)$ corner; defaults to centring the grid on the origin. |

The world **transform** (*pose*) is **not a field of the body** — it is owned by the solver and read by the body. This is the central ownership fact for a pixel body: the body owns its pixels and its mask but borrows its pose. The body id is a separate stable *opaque id* (`u64`) carried alongside for persistence.

Two per-tick bookkeeping records live alongside the body, written by the blit and consumed by clear and readback:

| Record | Abstract type | Meaning |
|--------|---------------|---------|
| Last-blit transform | optional *pose* | The transform the most recent blit used. |
| Written-positions list | array of (*world position*, body-local `u32 × 2`) | Every world cell the blit actually wrote, paired with the body-local cell it came from. |

The written-positions list is load-bearing in a way easy to miss: clear and readback operate on *these exact positions*, never on a recomputed footprint, so a body clears only what it wrote even after the solver moved it, displacement targets stay scoped per body, and erosion is attributed to the right cell. A re-implementation that recomputes the footprint on the clear/readback side reintroduces three distinct bugs (see [06 side notes](06-body-feedback.md#side-notes--observations--complaints)). The list is therefore part of the data model, not an optimization.

The body also carries transient lifecycle markers (*shape-modified*, *collider-stale*, *awaiting-collision*, *stabilizing*) whose semantics are [06 — Lifecycle gating](06-body-feedback.md#lifecycle-gating). As data they are presence-markers — a body either has the marker or does not — carrying at most a small counter (stabilizing's frames-remaining `u32`).

**Memory characteristics.** Cardinality: one per spawned body; bodies are crates, planks, fragments, so $W \times H$ is small (tens on a side) and the count is in the hundreds, not millions. Contiguity: `surface` and `shape_mask` are each contiguous and parallel-indexed. Hot/cold: warm per body — the per-tick work scales with body footprint, not the world. Lifetime: allocated on spawn or split, freed on destroy; a body's pixels do **not** live in the pool.

## The collision mesh and the per-tile cache

The contour pipeline turns occupancy into colliders; its four stages are owned by [05 — Pixels → rigid body](05-pixel-to-body.md). The schema here fixes the derived-artifact structures and the cache.

A **tile collision mesh** is the cached per-tile result holding both the simplified outline and the triangulation:

| Field | Abstract type | Meaning |
|-------|---------------|---------|
| `polylines` | array of (array of `f32 × 2`) | Closed simplified boundary loops in world coordinates (stage 2 output). |
| `triangles` | array of *polygon mesh* | The triangulated interior (stage 3 output): each entry is a vertex array (`f32 × 2`) plus triangle index triples. |
| `generation` | `u64` | Monotonic counter stamped on insert, for invalidation tracking. |
| `generation_time_ms` | `f32` | Wall-clock cost of generating this mesh (diagnostics). |

The **collision cache** is the evicting per-tile store:

| Field | Abstract type | Meaning |
|-------|---------------|---------|
| `meshes` | map from *tile position* → *tile collision mesh* | The cached results, keyed by world tile position. Owns its meshes. |
| `in_flight` | set of *tile position* | Tiles with a background meshing task running, so a second is not dispatched; also the stale-result guard. |
| `generation` | `u64` | Global generation counter, bumped on every insert. |

The cache owns its meshes. The stale-result rule is a contract: a mesh returned by a background task is inserted only if its tile is still `in_flight`; a tile invalidated while its task ran discards the returned mesh ([05](05-pixel-to-body.md#where-and-when-it-runs)). A collider is a **derived artifact, never edited in place** — any pixel change throws the whole region's mesh away and re-derives it.

**Memory characteristics.** Cardinality: one cache; bounded by the meshed tiles near collision query points (a small neighbourhood, reference radius $3$ → $7 \times 7$ tiles per query point), not by the world. Contiguity: per-mesh vertex/index arrays are contiguous; the cache itself is an associative structure. Hot/cold: cold — meshes are generated on background tasks off the simulation thread and consumed per body, not per cell. Lifetime: a mesh lives until its tile is invalidated (a pixel change) or evicted; per-tick dirty sets feeding it are reused scratch.

## The coordinate and id types

The coordinate spaces and their floored-division decomposition are owned by [00 — Conventions](00-architecture.md#conventions) and [01 — Coordinate spaces](01-world-grid.md#coordinate-spaces-for-the-grid). The schema here fixes the integer widths, which are a deliberate part of the contract.

| Type | Abstract type | Why this width |
|------|---------------|----------------|
| World position | `i64 × 2` | The world is conceptually infinite; `i64` so positions never overflow. Signed for coordinates below/left of origin. |
| Chunk position | `i32 × 2` | One per $512$-pixel chunk; `i32` spans far more chunks than memory holds. |
| Local position (within chunk) | `u16 × 2` | Range $0\ldots511$; `u16` suffices and is always non-negative. |
| Tile position | `i64 × 2` | A world-space tile index spanning the infinite world; `i64` for the same reason as world position. |
| Material id | `u8` | $\le 32$ materials by the palette bound; `u8` is generous. |
| Color index | `u8` | Palette shade $0\ldots255$. |
| World rectangle | `i64 × 2` origin + `u32 × 2` extent | An origin in infinite space with a bounded extent. |

The width choices are a contract because the floored-division decomposition relies on signed arithmetic that rounds toward $-\infty$, and because local positions are *defined* non-negative by the modulo. A re-implementation that uses an unsigned world position, or a signed local position, breaks negative-coordinate addressing.

## Ownership graph

The ownership graph is the spine of the memory model: who allocates each structure, who frees it, and who merely borrows it. The cross-chunk view is the one *borrowing* node — it owns nothing and aliases the pool's chunks for the span of a tick.

```mermaid
flowchart TD
  World["World<br/>(per-entity)"]
  Pool["Chunk pool<br/>(fixed arena)"]
  Slot["Slot × pool-size<br/>(stable identity)"]
  Chunk["Chunk<br/>(1 MiB buffer + overlays)"]
  CellBuf["Cell buffer<br/>(C² cells)"]
  Overlays["Tile dirty rects · collision flags ·<br/>heat field · heat tracker"]

  Registry["Material registry<br/>(long-lived)"]
  Body["Pixel body × N<br/>(per entity)"]
  BodyGrid["Body surface + shape mask<br/>+ written-positions list"]
  Cache["Collision cache"]
  Mesh["Tile collision mesh × meshed-tiles"]

  View["Cross-chunk view<br/>(borrows — owns nothing)"]

  World -->|owns| Pool
  World -->|holds seed, tick, center| World
  Pool -->|owns| Slot
  Slot -->|owns for life| Chunk
  Chunk -->|owns| CellBuf
  Chunk -->|owns| Overlays

  Registry -.->|read by cells, owns nothing of theirs| CellBuf
  Body -->|owns| BodyGrid
  Cache -->|owns| Mesh

  View -. "borrows mutably, per tick" .-> Chunk
  Body -. "borrows pose from" .-> Solver["Rigid-body solver<br/>(external; owns poses)"]
```

Reading the graph:

- **The world owns the pool; the pool owns the slots; each slot owns one chunk buffer for its life.** This is a single ownership chain with no shared ownership and no per-frame allocation along it.
- **The registry owns its descriptors but owns nothing of the cells'** — cells merely index into it, so the registry is a read-only dependency of the cell, not an owner.
- **Bodies are per-entity and own their own pixel grid, shape mask, and written-positions list.** A body's pose is owned by the solver and borrowed; the body's pixels are *not* in the pool.
- **The cache owns its meshes**, evicting on invalidation.
- **The cross-chunk view borrows; it owns nothing.** It is constructed each tick from mutable references to the resident chunks and dropped at tick end. Its soundness is an external invariant (next section, and [11](11-interfaces.md)).
- **The solver is external** and owns the body poses; the engine borrows a pose to place a body's pixels and hands the solver colliders.

## Allocation & recycling strategy

The governing rule is **no per-frame heap allocation on the simulation hot path.** Every structure touched per cell or per tile is either pre-allocated and recycled or reused scratch; only per-body or per-streaming-event work allocates, and even that is bounded.

| Structure | Strategy |
|-----------|----------|
| Chunk cell buffers | **Fixed recycled arena.** All pool-size buffers are allocated once at world construction and reused forever; recycling clears contents (fill with void, zero heat) and reassigns position — never frees or reallocates. |
| Tile dirty rects, collision flags, heat field, heat tracker | Allocated once with their chunk; reset (not freed) on recycle. |
| Material registry | Allocated once at startup from config; immutable thereafter. |
| Pixel bodies + shape masks | **Allocated on spawn/split, freed on destroy.** A split allocates one tight-bounds body per connected component and frees the parent; this is the only routine per-event body allocation. |
| Collision cache meshes | **Evicting cache.** A mesh is allocated by a background task, inserted if still valid, and evicted on invalidation; the working set is bounded by the meshed neighbourhood, not the world. |
| Per-tick dirty sets / displacement targets / written-positions | **Reused scratch.** Per-tile dirty-chunk and dirty-pixel accumulators and per-body displacement-target lists are local scratch reused or freshly sized per body; they do not persist across ticks and are not part of long-lived state. |
| Cross-chunk view | **Per-tick transient**, built from borrowed references and dropped at tick end; allocates only a small position→pointer map, not any cells. |

The split path is worth singling out: it runs a union-find over the body's shape mask (`parent` and `rank` arrays sized to $W \times H$, allocated for the split and dropped after), groups pixels by root, and allocates one new tight-bounds body per surviving component ([07](07-splitting.md)). This is per-event, not per-tick, and scales with body footprint, not the world.

## Value and ownership semantics

Two rules govern how every structure is held, and they hold independently of language:

- **Cells and coordinates are value types, stored and passed by value in contiguous containers** — never individually heap-allocated, never boxed, never a reference type with per-element indirection. A per-cell heap object or a per-cell polymorphic reference is the same performance bug as a per-cell virtual call ([11](11-interfaces.md)): on the hot path a cell is a few bytes moved inline, and any indirection multiplies by $10^6$.
- **The pool is a fixed-length container that never resizes or reallocates.** It is sized once at construction and its buffers are reused for the session. That "never reallocates" property is precisely what lets the cross-chunk view (below) hold raw interior pointers into the pool's chunks safely for the span of a tick — if the backing store could move, those pointers could dangle.

Beyond these two, ownership follows the [ownership graph](#ownership-graph): the pool owns the chunk buffers, a body owns its own grid and mask, the cache owns its meshes, and the solver owns the poses the bodies borrow. Nothing on the hot path is reference-counted or shared; the one shared, run-time-swappable dependency is the page-in store ([11](11-interfaces.md)).

## The cross-chunk mutable view (special case)

The cross-chunk view is a temporary, aliasing, disjointness-guaranteed borrow over many chunks. The scheduling argument that makes it sound — the checkerboard guaranteeing that concurrently-running tiles touch disjoint cell regions — is owned by [03 — Cross-chunk access](03-parallel-scheduling.md#cross-chunk-access) and [the safety invariant](03-parallel-scheduling.md#the-safety-invariant). This section records only the *data-model* fact: the view is a map from chunk position to a mutable pointer to that chunk, handed to many threads at once with no run-time lock or ownership check, and its soundness is an **external invariant the view depends on but does not enforce.**

| Field | Abstract type | Meaning |
|-------|---------------|---------|
| `chunks` | map from *chunk position* → mutable pointer-to-chunk (interior-mutable cell) | Resolves a world cell's chunk and grants mutable access; aliases the pool's chunks. |

The contract, restated from [03](03-parallel-scheduling.md#cross-chunk-access) as a data-model constraint: **disjoint tiles ⇒ disjoint cell regions ⇒ safe concurrent mutation.** The view aliases; the scheduler guarantees the aliases never overlap at the same time. A re-implementation that puts the check *inside* the view (per-cell locks, bounds-checked single-owner access) defeats the entire purpose — the checkerboard exists precisely so the hot path needs no checks.

Expressing the view differs only in how *visible* the bargain is, never in the obligation. Where the type system models aliasing — forbidding two simultaneous mutable references to one object — the view requires an explicit, documented escape: an interior-mutability or raw-pointer construct whose safety justification *is* the checkerboard invariant. Where the type system has no aliasing model, the aliasing pointers are accepted silently and the same invariant is upheld by convention. Either way the soundness obligation is identical and discharged by the scheduler, not the compiler; only its visibility in the type system differs. This is the cleanest illustration of the document's thesis that the hot path's safety is a whole-system property, not a per-access one.

## Side notes / observations / complaints

- **The cell's reserved flags out-number its live ones.** Of eight flag bits, only `DIRTY` and `PIXEL_BODY` are load-bearing in the reference; `SOLID` is vestigial, and `FALLING`/`BURNING`/`WET` are reserved-for-future-use bits that the movement and (current) reaction code neither set nor read (confirmed against `pixel.rs` and [02 side notes](02-cellular-automata.md#side-notes--observations--complaints)). I documented the bit positions as a serialization contract because they are uploaded and saved, but a re-implementer should know that four of the eight bits carry no behaviour today — the cell is functionally a 2-bit-flag structure wearing a `u8`. Keeping the full byte is still right (free padding to 4 bytes, and the bits are pre-reserved), but do not infer a momentum model from `FALLING` existing.

- **The body's transform is the one borrowed field, and it is easy to model as owned by mistake.** The reference makes the pose an external component the solver writes; the body reads it. A re-implementation that stores the pose *in* the body and updates it from the solver each frame will work but inverts the ownership the rest of the design assumes (readback and recovery both treat the pose as authoritative-elsewhere). I put the pose outside the body's schema deliberately to preserve that, but it is the single field most likely to be mis-assigned in a port.

- **The pool reserves 12 slots but the live window activates fewer.** The pool is sized $4 \times 3 = 12$ from the window constants, but the reference's window arithmetic activates only $4 \times 2 = 8$ resident positions (an apparent half-open-range off-by-one flagged in [01 side notes](01-world-grid.md#side-notes--observations--complaints)). For the data model this means the pool's *capacity* (12) and its *typical occupancy* (≤8) differ; the `acquire` path tolerates this by construction (it drops an assignment when no slot is free), so the cardinality figures in this document use the pool capacity (12) as the hard upper bound on live chunks, which is correct regardless of how the off-by-one resolves.

- **Two parallel structures encode the same "is this body cell present" fact.** A body's `surface` (cells) and `shape_mask` (booleans) are parallel arrays, and the setter writes both at once. The mask is the source of truth, but the redundancy means a re-implementation must keep them in lockstep — there is no single structure that is authoritative, which is a small denormalization the reference accepts for cheap iteration. A `MultiArrayList`-style struct-of-arrays (Zig) or a packed presence bit inside the cell would unify them, but the reference keeps them separate, and split/readback both assume the separation.

- **The collision cache and mesh are fully built but, at HEAD, the terrain meshes feed only the debug renderer, not the solver.** As [05 side notes](05-pixel-to-body.md#side-notes--observations--complaints) records, the per-tile `TileCollisionMesh` is consumed by gizmos; only the pixel-body collider path (behind a build flag) constructs actual solver shapes. I formalized the cache and mesh to their *intended* role (terrain colliders so bodies collide with the world) because that is the design the spec carries, but a re-implementer wiring the data model should know the terrain-mesh-to-solver edge is the one ownership edge that is present in structure but not yet in dataflow.

- **The `generation_time_ms` field on the mesh is diagnostics riding in a data structure.** It is wall-clock instrumentation, not part of the collision contract; I listed it for completeness but a clean re-implementation would carry it in a side channel rather than baking a profiling float into the cached artifact.
