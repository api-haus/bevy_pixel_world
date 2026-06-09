# 11 — Interfaces, traits & dispatch

This document is the second half of the implementation-contract layer. [10 — Data model](10-data-model.md) formalizes the structures, their memory, and their ownership; this document formalizes the **operations** — which subsystem boundaries are genuine plug-points that should be interfaces, which are hot data accesses that must never become interfaces, and for each genuine seam, the abstract contract and whether it should be dispatched statically or dynamically. The algorithms behind every seam already live as pseudocode in [00](00-architecture.md)–[09](09-rendering.md); this document gives the contracts (signatures, pre/postconditions, dispatch choice), never the bodies.

## The principle: hot data access is not an interface

The single decision that governs this document is whether a boundary is **hot data access** or a **cold seam**.

- **Hot data access** is touched on the per-cell or per-tick path — millions of times a tick. It must be a direct, statically-dispatched read or write of plain contiguous data ([10](10-data-model.md)). Routing it through a virtual call, an interface dispatch, or a boxed closure is a performance bug: the indirection defeats inlining, pollutes the branch predictor, and multiplies a per-cell cost by $10^6$. These boundaries are *documented as data structures with direct access*, never as dynamic interfaces — even when the operation "feels like" it wants polymorphism (the material lookup is the canonical trap).
- **Cold seams** are touched rarely, per-body, per-tile-mesh, or per-streaming-event. They are the genuine configurable plug-points: the host physics solver, the contour mesher strategy, the memory allocator, the upload sink, the page store. Indirection here costs nothing measurable and buys real swappability, so a dynamic interface or vtable is acceptable.

An interface is the right tool exactly when the *cost of indirection is paid rarely* and the *benefit of swappability is real*. On the cell path neither holds; at the solver boundary both do.

### Classification of every subsystem boundary

| Boundary | Frequency | Classification | Why |
|----------|-----------|----------------|-----|
| Cell read/write by world coordinate | per cell, per tick | **Hot — inline, static.** | The innermost operation; an accessor that fails to inline multiplies by $10^6$. |
| Swap two cells | per move, per tick | **Hot — inline, static.** | The whole CA is built from this; it is a struct field exchange. |
| Cross-chunk view (resolve + mutate a cell) | per boundary cell, per tick | **Hot — inline, static** (the *view*); its construction is cold. | The view is data with raw-pointer access ([10](10-data-model.md#the-cross-chunk-mutable-view-special-case)); making access virtual would tax every boundary cell. |
| Material id → descriptor lookup | per cell, per tick | **Hot — array index, NOT an interface.** | The canonical trap: feels polymorphic, is a `registry[id]` load. |
| Deterministic hash / RNG | per coin-flip, per cell | **Hot — static, free function.** | A pure arithmetic function; never dynamic. |
| Dirty-rect expand / tick / read | per active tile, per tick | **Hot — inline, static.** | Warm per tile; a small state-machine method, inlined. |
| Rigid-body solver (create/step/query) | per body, per frame | **Cold — dynamic interface.** | The big external dependency; swappable solver is a real requirement. |
| Contour mesher (occupancy → collider) | per dirty tile / per changed body | **Cold — strategy, static or dynamic.** | A swappable algorithm choice ([05](05-pixel-to-body.md)). |
| Allocator (memory provider for pools/arenas/caches) | per allocation event | **Cold — interface.** | The explicit-memory seam. |
| Dirty-cell upload sink | per dirty chunk, per frame | **Cold — interface (partly out of scope).** | The render-upload output ([09](09-rendering.md)). |
| Chunk page-in / page-out store | per streaming event | **Cold — interface (partly out of scope).** | Residency paging ([01](01-world-grid.md)). |

The rest of this document specifies the cold seams. The hot accesses are specified as data in [10](10-data-model.md); they appear here only in the classification table and, for the material registry and the grid access, as a contract that explicitly forbids dynamic dispatch.

## Hot accesses, stated as anti-interfaces

Two boundaries are worth an explicit contract precisely because a naïve design would make them interfaces.

### Material registry — read-hot lookup, not a dynamic interface

The registry resolves a material id to its descriptor. The temptation is an `IMaterial` interface with virtual `density()`, `state()`, `on_burn()` — and that is exactly wrong on the hot path, because every cell reads its material's `state` and `density` every tick.

> **Contract.** `resolve(id: material_id) -> &Material` is a **bounds-free indexed load** `registry[id]` into a contiguous array ([10](10-data-model.md#the-material-and-the-material-registry)). The descriptor's fields are read directly. There is no per-material virtual dispatch.
>
> **Precondition.** `id` is a valid registry index (guaranteed because ids are only minted by the registry build).
> **Postcondition.** Returns a reference to immutable descriptor data, valid for the registry's lifetime.
> **Invariant.** The registry is immutable after construction; the read never allocates and never fails.

The *construction* of the registry from config — parsing, resolving material-name cross-references, leaking names to static storage — is the cold half and *may* go through a config-loading seam. The two must not be conflated: build cold, read hot.

### Grid / cross-chunk cell access — inline, with a borrow lifetime

Reading, writing, and swapping cells by world coordinate is the hottest operation set. The contract is the data-access surface of the cross-chunk view ([10](10-data-model.md#the-cross-chunk-mutable-view-special-case)), stated as operations.

> **Contract.**
> - `get(world_pos) -> Option<&Cell>` — resolve the owning chunk and read; `None` if the chunk is not resident (treated as a wall by the density predicate, [02](02-cellular-automata.md#displacement-by-density)).
> - `get_mut(world_pos) -> Option<&mut Cell>` — resolve and grant mutable access.
> - `swap(a, b)` — exchange the full contents of two cells, which may resolve to the same or two different chunks ([02](02-cellular-automata.md#the-swap-is-the-whole-engine)).
> - `get_two_mut(chunk_a, chunk_b)` — disjoint mutable access to two distinct chunks for a boundary-straddling swap.
>
> **Precondition.** Concurrent callers touch disjoint cell regions — upheld by the checkerboard, not checked here ([03](03-parallel-scheduling.md#the-safety-invariant)).
> **Postcondition.** A swap leaves both cells holding the other's prior contents and wakes the five neighbours of the vacated cell ([02](02-cellular-automata.md#the-swap-is-the-whole-engine)).
> **Invariant.** The view borrows the resident chunks for the tick and owns none of them; its access is unchecked and statically dispatched.

The borrow lifetime is the subtle part: the view is constructed from mutable references to the resident chunks, lives for the span of one tick's dispatch, and is dropped at the barrier. The access is expressed inline — a raw or interior-mutable pointer, never a checked accessor — and the disjointness is the external invariant detailed in [10](10-data-model.md#the-cross-chunk-mutable-view-special-case). Dispatch is **always static** — there is no version of this seam where a virtual call is acceptable.

## Cold seam — rigid-body solver

The solver is the canonical cold dynamic seam: a conventional 2D rigid-body engine the spec treats as a black box ([06 — Solve](06-body-feedback.md#5--solve)). It is the largest external dependency and the one most likely to be swapped (different host engines, a headless test stub, a deterministic replacement), so a dynamic interface is the right shape, and its per-body-per-frame frequency makes the indirection free.

> **Contract.** The solver provides, per body and per step:
> - `create_body(initial_pose, kind) -> body_handle` — register a dynamic body; returns an opaque handle.
> - `destroy_body(body_handle)` — remove a body (on despawn or split-into-fragments).
> - `attach_collider(body_handle, compound)` — attach the triangle-compound collider derived by the mesher ([05 — Stage 4](05-pixel-to-body.md#stage-4--collider)); replaces any prior collider (re-derivation is wholesale, [05](05-pixel-to-body.md#re-derivation-on-pixel-loss)).
> - `get_pose(body_handle) -> pose` / `set_pose(body_handle, pose)` — read the post-solve transform / place a body.
> - `set_velocity(body_handle, linear: f32×2, angular: f32)` — seed velocity (notably fragments inherit the parent's at split, [07](07-splitting.md)).
> - `step(dt)` — integrate one step: gravity, contacts against terrain and other bodies, velocity.
> - `query_contacts(body_handle) -> contacts` — read contacts where the engine needs them (out of scope for the core loop; listed for completeness).
>
> **Preconditions.** A handle passed to any per-body call was returned by `create_body` and not yet destroyed; a collider attached is a valid compound ([05](05-pixel-to-body.md)).
> **Postconditions.** After `step`, every live body's pose reflects one integrated step; `get_pose` returns it. `create_body` followed by `attach_collider` makes the body collidable on the next `step`.
> **Invariants.** The solver owns body poses ([10](10-data-model.md#the-pixel-body-and-its-shape-mask)); the engine borrows them. The solver never reads pixels — it sees only colliders.

This is the seam to dispatch **dynamically**: the contract is realized as a vtable-style indirection — one function-pointer call per operation — behind an opaque body handle. The indirection is paid once per body per frame (hundreds of calls, not millions), so its cost is negligible, and in return the solver becomes swappable at run time: a different host engine, a headless stub, or a deterministic replacement. A statically-dispatched, monomorphized solver is possible and marginally faster, but it forfeits run-time swappability, which is rarely the right trade for a per-body seam.

## Cold seam — contour mesher

The contour mesher is the pixels-to-collider pipeline ([05](05-pixel-to-body.md)): marching squares → simplification → triangulation → collider. It is a *strategy* seam — the four stages are fixed in role but the triangulator in particular is swappable (the reference uses constrained Delaunay; the talk uses an ear-clipper; either satisfies the stage contract, [05 side notes](05-pixel-to-body.md#side-notes--observations--complaints)). It runs per dirty tile and per changed body, off the simulation thread, so its frequency is cold.

> **Contract.** `mesh(occupancy, frame, tolerance) -> collider_geometry` where:
> - `occupancy` is a bordered binary grid — `true` iff a collision pixel ([05 — Stage 1](05-pixel-to-body.md#stage-1--marching-squares)), with the outermost ring forced empty so edge shapes close.
> - `frame` is the coordinate frame (world for terrain tiles; body-local-then-origin-offset for bodies, [05 — The two callers](05-pixel-to-body.md#the-two-callers)).
> - `tolerance` is the Douglas–Peucker $\varepsilon$ (reference: 1 px terrain, 0.5 px body).
> - The result is the simplified polylines plus the triangle set (terrain may stop at the polylines, [05 — Static collision](05-pixel-to-body.md#static-collision-the-hollow-body-optimization)).
>
> **Preconditions.** The occupancy grid is bordered and the border ring is empty.
> **Postconditions.** Every output polyline is closed; every output triangle has non-near-zero area; the geometry is faithful to the occupancy (a derived artifact, never edited in place, [05](05-pixel-to-body.md#re-derivation-on-pixel-loss)).
> **Invariants.** Pure: the same occupancy and tolerance yield the same geometry; no shared state.

The mesher decomposes into per-stage strategy points, of which the triangulator is the one most worth making swappable.

Static dispatch is recommended because the triangulator is chosen at build time, not per call, and monomorphizing lets the optimizer inline the per-triangle inner work; the mesher is cold per *invocation* but the triangulator's inner loop over polygon vertices is itself moderately hot, so a virtual call *inside* it would be the same anti-pattern as a per-cell virtual call at smaller scale. Reserve dynamic dispatch for the case where a tool needs to switch mesher implementations at run time to compare them.

## Cold seam — hash / deterministic RNG

The RNG is the pure function `(seed, tick, x, y) → value` that supplies every coin flip ([00 — Determinism](00-architecture.md#determinism-and-time), [02 — Determinism](02-cellular-automata.md#determinism-hashing-instead-of-state)). It is *hot* in call count (every air-resistance / drift / direction-flip / scan-direction decision) but it is a **pure free function**, so it is "cold" in the sense that matters for this document: it is never a dynamic interface — there is nothing to swap and no state to hold.

> **Contract.** `hash(seed, tick, x, y) -> u64`, a stateless integer hash; channels are obtained by mixing a distinct large constant into the seed so independent decisions decorrelate ([02](02-cellular-automata.md#determinism-hashing-instead-of-state)). A $1/N$ event is "the hash is a multiple of $N$".
>
> **Preconditions.** None.
> **Postconditions.** Deterministic — identical inputs yield identical output, on every thread, every run.
> **Invariants.** Pure, no shared state, no allocation; this is what makes the parallel CA lock-free and the world reproducible.

There is no interface here, and that is the point: a deterministic RNG is the one piece that must *not* be behind an indirection or hold state, or determinism and lock-free parallelism both break. It is a pure free function, statically dispatched and inlined. If a re-implementation wants a different hash, it changes that function — it does not introduce a random-source seam.

## Cold seam — allocator

The allocator is the memory provider the engine borrows to build its pools, arenas, and caches ([10 — Allocation & recycling](10-data-model.md#allocation--recycling-strategy)). It is the explicit-memory seam — the plug-point through which the engine obtains every long-lived buffer and every per-frame scratch block. Its frequency is per *allocation event* — pool construction, body spawn/split, mesh build — never per cell, so it is firmly cold.

> **Contract.** `alloc(size, align) -> block` / `free(block)` (and a typed `alloc_slice<T>(n)` convenience). The engine calls it at construction (the fixed chunk arena), on body spawn/split, and on mesh build/evict — **never on the per-cell or per-tick hot path** ([10](10-data-model.md#allocation--recycling-strategy)).
>
> **Preconditions.** `free` receives a block previously returned by the same allocator.
> **Postconditions.** `alloc` returns a block of at least `size` bytes at the requested alignment, or signals failure.
> **Invariant.** No allocation occurs on the simulation hot path; the allocator is touched only at the cold boundaries above.

The seam is unavoidable and explicit only where the language has no implicit global allocator: there, every allocating routine takes an allocator parameter, and the engine threads one through construction — or several, a long-lived one for the pool and a per-frame arena for scratch. Where a global allocator exists the seam can be left implicit, but the spec's explicit-memory mandate means even then the pool's arena and the per-frame scratch allocator should be visible, injected seams rather than scattered ad-hoc allocations. Dispatch may be static or dynamic; either way the cost falls on the rare allocation event, never the hot path, so it does not matter.

## Cold seam — dirty-cell upload sink

The upload sink is the output boundary to the renderer: per dirty chunk per frame, the chunk's cell buffer is handed to a GPU texture ([09 — From cell to pixel](09-rendering.md#from-cell-to-pixel-the-gpu-data-path)). It is light and partly out of scope (rendering is doc 09's domain), but it is a genuine interface — the engine produces dirty-chunk notifications and a byte view; the consumer is swappable (a GPU backend, a headless capture, a test sink).

> **Contract.** `upload(chunk_pos, bytes)` — accept the verbatim cell-buffer bytes ([10](10-data-model.md#the-2d-surface-cell-buffer)) for a chunk whose `dirty` flag is set, and clear the flag ([01 slot `dirty`](10-data-model.md#the-chunk-pool-and-its-slots)). The sink decides what to do with the bytes (upload to a texture, discard, record).
>
> **Precondition.** `bytes` is the 4-bytes-per-cell row-major buffer in `material, color, damage, flags` channel order ([09](09-rendering.md#the-index-texture-color-model)).
> **Postcondition.** The sink has consumed the bytes; the chunk is no longer dirty.
> **Invariant.** The sink is write-only from the engine's side and never mutates simulation state.

Dispatch is dynamic in practice because the backend is chosen at run time (GPU vs headless), and the frequency (per dirty chunk per frame — tens, not millions) makes the indirection free. Marked partly out of scope: the byte-layout contract is owned here, but the texture format and shader are [09](09-rendering.md)'s.

## Cold seam — chunk page-in / page-out store

The page store is the residency-paging boundary: the source a chunk's pixels are loaded from when it enters the window, and the sink modified pixels are written to when it leaves ([01 — Assigning, recycling, and resetting a chunk](01-world-grid.md#assigning-recycling-and-resetting-a-chunk)). Disk paging proper is out of scope ([README](README.md#scope)); the seam is in scope because the engine has a clean plug-point here — a procedural seeder, a disk store, or an in-memory stub all satisfy it.

> **Contract.**
> - `page_in(chunk_pos) -> source` — provide a chunk's pixels: either loaded persisted bytes, or a procedural seed, or "absent" (seed fresh). The reference splits this into an async *load* then a *seed* ([01 residency state machine](01-world-grid.md#the-residency-window-and-the-chunk-pool)).
> - `page_out(chunk_pos, bytes)` — accept a leaving chunk's pixels for persistence **with body-blitted cells excluded** (bodies are stored separately, [06](06-body-feedback.md)); called only when the slot's `modified` flag is set.
>
> **Preconditions.** `page_out` receives the body-excluded byte view ([10 surface](10-data-model.md#the-2d-surface-cell-buffer)); `page_in` is asked for a position about to become resident.
> **Postconditions.** After `page_in` resolves, the slot's pixels are valid and the slot may advance to resident; after `page_out`, the chunk's bytes are durable (or the implementation has chosen to drop them).
> **Invariants.** The store never holds a borrow into a live chunk buffer across a tick; it copies. Body cells are never baked into a paged-out chunk.

Dynamic dispatch is correct: the store is chosen at world construction (procedural vs persisted vs stub), called per streaming event (rare), and the reference already models the seeder as a dynamically-dispatched, reference-counted object shared across the world. Marked partly out of scope: the *contract* (when called, what bytes, body exclusion) is owned here; the *disk format* and *async I/O* are not specified by this spec.

## Dispatch decision guide

The rule for choosing static vs dynamic dispatch per seam follows directly from the hot/cold classification and the swap-at-build-vs-run-time question:

1. **On the per-cell or per-tick hot path → always static, and prefer no seam at all.** Cell access, swap, material lookup, hash, dirty-rect ops. Indirection here multiplies by $10^6$. Document these as data with direct access ([10](10-data-model.md)), not interfaces.
2. **Cold seam, swapped at build time → static dispatch** (a build-time-specialized generic — monomorphization). The contour mesher and its triangulator, and any statically-bound allocator. Zero run-time cost, lets the optimizer inline; pays in compile time and code size.
3. **Cold seam, swapped at run time → dynamic dispatch** (a vtable behind a type-erased pointer). The rigid-body solver, the upload sink, the page store, and any run-time-bound allocator. One indirection per call, paid at per-body / per-chunk / per-event frequency where it is free.
4. **Pure stateless function with no swap requirement → free function, static, inlined.** The hash. Never an interface.

The tie-breaker when a seam could go either way (the contour mesher is the clearest case): choose static unless run-time swappability is a stated requirement, because static costs only compile time while dynamic costs a per-call indirection forever — and the indirection compounds if the seam's *inner* loop is itself non-trivial.

### The two realizations of a contract

Whatever the host language, an abstract contract is realized in one of exactly two ways, and the per-seam choice above is really a choice between them:

- **Monomorphization** — the compiler stamps out a specialized copy of the calling code for each concrete implementation, fixed at build time. Dispatch is static, the calls inline, there is no run-time indirection, and the implementation cannot be swapped at run time; the price is a larger binary and more compile time. A build-time-specialized generic, template, or compile-time type parameter is this.
- **A vtable** — one shared table of function pointers behind a type-erased self-pointer, selected at run time. Dispatch is dynamic and costs one indirection per call; the binary stays small and the implementation is swappable at run time. A run-time-polymorphic reference or object is this.

Every interface mechanism a language offers reduces to one of these two, so the decision is simply: monomorphization for build-time seams, a vtable for run-time-swappable ones. One trap recurs in managed or reference-typed environments — storing a value type behind a polymorphic reference silently heap-allocates (boxes) it, which on a warm path is the same mistake as a per-cell virtual call. Keep hot data as plain values, never behind a polymorphic reference.

## Side notes / observations / complaints

- **The reference's only run-time-polymorphic seam in the core loop is the page-in store.** The chunk seeder is the lone `Arc<dyn …>` in the hot loop's vicinity (`Arc<dyn ChunkSeeder + Send + Sync>` on the world), and it sits exactly where this document predicts a dynamic seam belongs — per-streaming-event, cold, genuinely swappable. The solver, the upload sink, and the allocator are *not* abstracted behind traits in the reference at all: the solver is a directly-named host engine behind a build flag, the upload is direct GPU-texture code, and the allocator is the global one. So the reference under-abstracts relative to this spec's contracts — it hard-wires three of the cold seams I documented as interfaces. That is a defensible choice for a single-target game ("this is a game, not a library", per the project's own code-style note), but a re-implementation aiming for portability should add the three seams this document specifies; I wrote them as the *intended* plug-points even though the reference inlines them.

- **The solver seam is leaky in the reference: it is gated by a `physics` build flag, and large parts of the body lifecycle are `#[cfg]`-conditional on it.** Collider generation, velocity, the dynamic-body kind, and the collision-query-point marker all vanish when physics is off, which means the solver is not a clean injected dependency but a compile-time presence/absence split threaded through the body code. A trait-object solver (or a no-op solver impl) would localize that to one injection point instead of scattering `#[cfg(physics)]` across spawn, split, and collider modules. I specified the seam as a clean interface; the reference's flag-gating is the leak.

- **The material registry is the textbook "looks like an interface, must be an array" case, and the reference gets it right.** `Materials::get(id)` is a bare `&self.entries[id.0 as usize]` — no trait, no virtual call — even though materials have rich per-substance behaviour (burn effects, blast resistance). The behaviour lives in *data the rules branch on*, not in *virtual methods the material dispatches*, which is exactly the hot-path discipline this document argues for. Worth holding up as the positive exemplar: a re-implementer reaching for `IMaterial` with virtual `Density` should look at this and stop.

- **The hash is called with the channel constants applied by the caller, not baked into the function.** `hash41uu64` is the raw mixer; the decorrelating channel constants ([02](02-cellular-automata.md#determinism-hashing-instead-of-state)) are mixed into the seed by each call site, not encapsulated. This keeps the function a pure free function (good) but spreads the channel-constant convention across call sites (a minor smell — a thin `channel(seed, CHANNEL_X)` helper would centralize the constants without adding an interface). I specified the contract as "channels obtained by mixing a distinct constant" and left the placement to the implementer.

- **There is no allocator seam in the reference at all.** Every structure uses the global allocator (`Vec`, `Box`, `HashMap`) directly. This document specifies an allocator seam because it is load-bearing for a Zig port and real for an explicit-C#/arena-C++ port, but the reference has nothing to map it onto — the per-language allocator row for Rust ("the global allocator by default") is what the reference actually does. A re-implementer in Zig must add this seam from scratch; it is the one contract in this document with no reference antecedent.
