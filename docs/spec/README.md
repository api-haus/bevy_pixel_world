# Falling-Sand + Rigid-Body Engine — Technical Specification

This is a framework-agnostic specification of a *Noita*-style "falling everything" engine: a per-pixel cellular-automata world coupled to a rigid-body physics simulation, where clusters of pixels become rigid bodies, bodies are carved and split by the world, and explosions reshape both. It describes the **method**, not any one implementation. It is written to be re-implemented from scratch in any language with a 2D physics solver and a way to draw a texture.

The thing being specified is an **engine**, delivered to game developers as a **source-code library**. A game is built on it by compounding a **static, compile-time data layout** — a chosen set of per-cell data layers — on top of the engine's simulation, coupling, and rendering primitives. The spec therefore serves two readers: the engine implementor rebuilding these primitives in some language, and the game developer reasoning about how to lay their own data on them. Where a decision is genuinely the developer's to make, the spec marks it as a design space with its deciding factors rather than a fixed shape — most centrally the [data-layer architecture](10-data-model.md#the-data-layer-architecture-a-static-extension-problemspace).

The original design intent is Petri Purho's GDC 2019 talk *"Exploring the Tech and Design of Noita."* This spec reconstructs the same pipeline at the level of data structures and algorithms, calibrated against one working reference implementation, so a reader can rebuild it without reading messy source.

## Scope

**In scope** — the basic method of *simulating* and *rendering* the cellular automata and the physics bodies:

- the cell/material model and the world grid (chunks, tiles, dirty rectangles);
- the cellular-automata update rules (powder, liquid, gas, solid) and their determinism;
- parallel scheduling of the single-buffer simulation (checkerboard phases);
- the optional reaction layer (heat and combustion);
- the pixels → rigid-body pipeline (marching squares → simplification → triangulation → collider);
- the two-way coupling between the grid and the bodies (blit, readback, displacement);
- topology changes: splitting a body when it is cut, and detonation;
- rendering the grid and the bodies to screen;
- the **data-layer architecture** — how per-cell data is composed from static, compile-time layers, and the factors a developer uses to lay out their own ([10](10-data-model.md#the-data-layer-architecture-a-static-extension-problemspace)).

**Out of scope** — everything that is not the core simulate/render method: world generation and seeding, save/load and disk streaming (beyond the in-memory residency window it implies), input, cameras as a feature, spawning UX, debug tooling, and any game-design layer. Runtime-dynamic data-layer layouting is excluded by design — a game's layout is a static, compile-time choice ([10](10-data-model.md#the-data-layer-architecture-a-static-extension-problemspace)).

## Reading order

| # | Document | What it covers |
|---|----------|----------------|
| 00 | [Architecture](00-architecture.md) | The dual simulation, spatial hierarchy, data model, the master frame loop, glossary, conventions. **Read first.** |
| 01 | [World grid](01-world-grid.md) | Chunks, tiles, cells; dirty rectangles and sleep/wake; the residency window; coordinate spaces. |
| 02 | [Cellular automata](02-cellular-automata.md) | The material model and the per-state movement rules; density displacement; deterministic randomness; the swap operation. |
| 03 | [Parallel scheduling](03-parallel-scheduling.md) | The single-buffer constraint and the checkerboard phases that make the CA thread-safe; grid jitter. |
| 04 | [Reactions (heat & fire)](04-reactions.md) | The optional reaction layer: the downsampled heat field, combustion propagation, and material transformation. |
| 05 | [Pixels → rigid body](05-pixel-to-body.md) | Deriving a collider from a pixel cluster: marching squares, simplification, triangulation; caching and regeneration. |
| 06 | [Body ↔ grid coupling](06-body-feedback.md) | How a body and the CA share one grid each tick: blit, readback, clear, solve, recover position; pixel displacement. |
| 07 | [Splitting](07-splitting.md) | Re-deriving connected components after a body loses pixels, producing several independent bodies. |
| 08 | [Detonation](08-detonation.md) | Radial blast against terrain and bodies; blast resistance; ejecting pixels; triggering splits and regeneration. |
| 09 | [Rendering](09-rendering.md) | Uploading dirty cells to a GPU texture; palette and depth shading; drawing bodies; mapping the world to the screen. |
| 10 | [Data model](10-data-model.md) | *Implementation-contract layer.* Concrete schemas, byte layout, ownership, and allocation/recycling of every structure, and the value and ownership semantics they imply. |
| 11 | [Interfaces](11-interfaces.md) | *Implementation-contract layer.* Which boundaries are hot data (never an interface) versus cold seams — the solver, mesher, allocator, sinks — each as an abstract contract with a static-or-dynamic dispatch choice. |

Documents 01–04 describe the cellular-automata world. Documents 05–08 describe the rigid-body half and its coupling to the world. Document 09 is orthogonal to both, and document 04 is optional — the engine runs without reactions. Documents 00–09 describe the *method*; documents 10–11 are the **implementation-contract layer** — read them when turning the method into real code, especially across languages with different interface and memory models.

## How to use this spec

Each document is self-contained at the level of *what to build* and *why*, and cross-links to its neighbours rather than restating them. Data structures are given as field tables; algorithms as numbered steps or short language-agnostic pseudocode; flows and state machines as Mermaid diagrams; quantitative relationships as formulas. Documents 00–09 contain deliberately no implementation code — the shape is what transfers between languages, not the syntax. Documents 10–11 add the formal data schemas and interface contracts as single abstract forms — each pitched to subsume the target languages' differing interface and memory models, never enumerated one language at a time.
