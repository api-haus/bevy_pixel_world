# 07 — Splitting

A pixel body is a single rigid body backed by a single connected pixel cluster, and its collider ([05](05-pixel-to-body.md)) is one closed outline traced around that cluster. When the world carves pixels out of the body — the cellular automaton destroys them, a brush erases them, or a blast ejects them ([08](08-detonation.md)) — the remaining present cells of the shape mask may no longer form one connected region. **Splitting** is the act of re-deriving those remaining cells into their connected components and giving each component its own independent body, so that two halves of a severed body can be moved apart by the solver instead of staying welded together by one shared collider.

This document owns the connected-components mechanism and the re-derivation of bodies from it. It does not own how pixels are removed (the cellular-automata destruction and brush erasure paths are in [06](06-body-feedback.md); the blast path is in [08](08-detonation.md)) nor how a collider is built from a cluster ([05](05-pixel-to-body.md)); it references those.

## Why a body must be split, not merely re-meshed

The collider of [05](05-pixel-to-body.md) is a single closed contour around one connected cluster. If a body is cut into two disjoint pieces and only its collider were regenerated, the contour pipeline would either trace one of the pieces and silently drop the other, or — worse — produce one collider that still spans the gap, keeping the two halves rigidly welded across empty space. Either way the solver continues to treat the body as a single rigid unit, so the two halves can never drift apart. The correct response to a disconnection is therefore not a re-mesh of one body but a *replacement* of one body by several: one new body per connected piece, each with its own outline, each free for the solver to translate and rotate on its own. Collider regeneration ([05](05-pixel-to-body.md)) handles a shape that *shrank but stayed connected*; splitting handles a shape that *fell apart*.

## The trigger

Splitting is driven by a single per-body flag, the **shape-modified flag**, raised whenever a body's shape mask loses one or more present cells. Three removal paths raise it, and all converge on the same flag and the same downstream split test:

| Removal path | Where it lives | When in the frame |
|---|---|---|
| Brush / external erasure | [06](06-body-feedback.md) | Before the CA step, when blitted cells are found void or unflagged. |
| CA destruction (erosion, burning, dissolving) | [06](06-body-feedback.md) | After the CA step, by reading back destroyed blitted cells. |
| Blast ejection | [08](08-detonation.md) | After the CA step, before readback. |

Each path clears the affected cells from the shape mask and raises the shape-modified flag on the body. The split system runs once per frame after all removal paths have applied their changes, examining only the bodies whose flag is set; bodies that lost no cells this frame are skipped entirely. The flag's lifecycle is owned by [06](06-body-feedback.md) for the readback paths and [08](08-detonation.md) for the blast path — this document consumes the flag, it does not set it.

The first two rows are the two destruction-detection passes [06](06-body-feedback.md#3--readback--two-destruction-detection-passes-bracketing-the-blit) runs at the two ends of the blit, not one detection point applied twice for redundancy: brush erasure is reconciled *before* the blit so a between-tick edit is not overwritten when the body re-blits, and CA destruction is read back *after* the CA step. Both are required — neither pass alone raises the flag for both destruction sources, so a split can be triggered by a between-tick brush dig only because the pre-blit pass retired the dug-out cells before the blit re-derived the shape.

```mermaid
flowchart TD
  L["Pixels lost from a body's shape mask<br/>(CA destruction · brush erasure · blast)"]
  F["Shape-modified flag raised on the body"]
  S["Split system labels the present cells<br/>into connected components"]
  N{"How many<br/>components?"}
  Z["0 — body fully destroyed:<br/>lift its pixels from the grid, despawn it"]
  O["1 — body still connected:<br/>clear flag, request collider regeneration (doc 05)"]
  M["N &gt; 1 — body fragmented:<br/>despawn parent, spawn one new body per component"]
  L --> F --> S --> N
  N -->|0| Z
  N -->|1| O
  N -->|"N &gt; 1"| M
```

## Connected components

A **connected component** is a maximal set of present (solid) cells of the shape mask in which every pair of cells is joined by a path of present cells that step only between immediate neighbours. The reference implementation uses **4-connectivity**: a cell's neighbours are the cells immediately above, below, left, and right of it. Diagonal-only contact does **not** join two cells into the same component — two pixels touching corner-to-corner belong to different components unless an orthogonal path also links them. This matches the outline tracing of [05](05-pixel-to-body.md), which treats a diagonal pinch as a separation rather than a join.

The labeling answers one question per call: are the body's remaining present cells one region or several, and which cells belong to each? The reference uses a disjoint-set (union-find) sweep, but any single-pass labeling — iterative flood fill, two-pass scan-line labeling, union-find — yields the same partition. The flood-fill form below is the clearest statement of the result.

### Component descriptor

Each discovered component is described by the cells it contains and the tight axis-aligned bounding box of those cells within the parent's local pixel grid:

| Field | Meaning |
|---|---|
| `pixels` | The parent-local coordinates of every present cell in this component. |
| `min_x`, `min_y` | The lower corner of the component's tight bounding box, in parent-local coordinates. |
| `width`, `height` | The bounding-box extent: $\text{width} = \max_x - \min_x + 1$, $\text{height} = \max_y - \min_y + 1$. |

Components are returned ordered by cell count, largest first, so the dominant remaining fragment is processed first; the ordering does not change the outcome, only the sequence of work.

### Labeling pseudocode

```
function label_components(shape_mask, width, height):
    visited ← all false, sized width × height
    components ← empty list

    for each cell (x, y) in row-major order:
        if shape_mask[x, y] is present and not visited[x, y]:
            # Start a new component; flood the region reachable
            # from this seed through present, orthogonal neighbours.
            pixels ← empty list
            queue ← [ (x, y) ]
            mark visited[x, y]

            while queue not empty:
                (cx, cy) ← pop(queue)
                append (cx, cy) to pixels
                for (nx, ny) in 4-neighbours(cx, cy):       # up, down, left, right
                    if in bounds and shape_mask[nx, ny] is present
                       and not visited[nx, ny]:
                        mark visited[nx, ny]
                        push (nx, ny) onto queue

            bbox ← tight bounding box of pixels
            append Component{ pixels, bbox } to components

    sort components by pixel count, descending
    return components
```

A cell that is absent in the shape mask is never seeded and never visited, so empty space partitions the grid for free. The descriptor's bounding box is computed once the component's full cell list is known.

## Re-derivation

The split system inspects the component count and takes one of three actions.

### One component — connected, no split

When the present cells still form exactly one component, the body lost pixels but did not fall apart. No new body is created. The shape-modified flag is cleared and the body is requested for collider regeneration, so the next post-simulation pass re-meshes the shrunken (but still connected) outline ([05](05-pixel-to-body.md)). The body entity, its identity, its transform, and its motion are all preserved unchanged.

### Zero components — fully destroyed

When no present cells remain, the body has been entirely consumed. Its pixels are lifted out of the grid — the cells it had blitted in are cleared so no orphaned pixels are left behind — and the body is removed: despawned from the solver and queued for removal from persistence. Nothing is spawned in its place.

### More than one component — fragmentation

When the present cells form two or more components, the body has been cut apart. The original (parent) body is **destroyed and replaced**: it is not reused. The parent's blitted pixels are first cleared from the grid, the parent is despawned and queued for removal from persistence, and then **one new body is spawned per component**. Reusing the parent for the largest piece is deliberately avoided; replacing all components uniformly keeps the per-fragment construction identical and avoids special-casing which piece "is" the original.

Each new body is constructed from its component as follows.

**Cropped pixel grid and shape mask.** The new body's pixel grid is sized to the component's tight bounding box (`width` × `height`). Each present cell of the component is copied from the parent's grid at the parent-local coordinate into the fragment grid at the coordinate offset by the bounding-box corner:

$$(\text{local}_x,\ \text{local}_y) = (p_x - \min_x,\ p_y - \min_y)$$

Copying a cell into the fragment's grid simultaneously marks it present in the fragment's shape mask, so the fragment's mask is exactly the component and nothing else. The bounding-box crop means each fragment carries only its own pixels with no wasted margin.

**Origin and world transform that preserve world position.** Each fragment must appear exactly where its pixels already are in the world at the instant of the split — the body changes identity, but no pixel visibly moves. The fragment's local origin is the standard centring offset for its bounding-box dimensions (the same convention every body uses, owned by [06](06-body-feedback.md)): the grid is centred on the body's transform origin. The fragment's world translation is the parent's blit transform applied to the component's centre point expressed in the parent's local frame:

$$\mathbf{c}_{\text{local}} = \left(\min_x + \tfrac{\text{width}}{2} + \text{origin}^{\text{parent}}_x,\ \ \min_y + \tfrac{\text{height}}{2} + \text{origin}^{\text{parent}}_y\right)$$

$$\mathbf{t}^{\text{frag}}_{\text{world}} = T^{\text{parent}}_{\text{blit}}\bigl(\mathbf{c}_{\text{local}}\bigr)$$

The fragment inherits the **parent's rotation** for its own orientation, so applying the parent's full blit transform (rotation included) to the component centroid lands the fragment's centred grid back over the same world pixels the parent occupied. Because the centroid is mapped through the same transform the parent's pixels were blitted with, the fragment's pixels overlay their previous world positions to within rounding.

**Inherited motion.** Each fragment inherits the parent's linear and angular velocity verbatim. Giving every piece the parent's motion is what makes a cut body's halves continue along the parent's trajectory and then separate under the solver's contacts and gravity, rather than dropping to rest at the cut. Any difference in how the pieces move thereafter emerges from the solver acting on their now-separate colliders and centres of mass; the split itself imparts no extra impulse.

**Collider and re-presence in the grid.** Each new body has its collider generated from its cropped cluster ([05](05-pixel-to-body.md)) before it is registered with the solver, and its pixels are blitted into the grid at its new transform with its written positions tracked (so the next frame's readback can again detect destruction). A fragment whose collider cannot be derived — for example a piece too small or too thin for the contour pipeline to close an outline around — is dropped rather than spawned, which is the engine's effective minimum-size handling: a fragment survives only if [05](05-pixel-to-body.md) can build a valid collider for it. A component with an empty cell list (which cannot occur for a real component but is guarded) likewise produces no body.

```text
Before — one body, one collider           After — two bodies, two colliders

    █ █ ░ █ █                                  █ █       █ █
    █ █ ░ █ █   ← cut: middle                  █ █       █ █
    █ █ ░ █ █      column cleared              █ █       █ █
    █ █ ░ █ █                                  █ █       █ █

    Label the remaining cells into connected components:
    two components found  →  despawn the parent, spawn one body per component.
```

In the before/after diagram, the parent's middle column was cleared by a removal path, leaving two columns of present cells joined only across the now-empty gap. The 4-connectivity labeling finds two components; the parent is despawned and two new bodies are spawned, each cropped to its own column, each placed over the world pixels it already covered, each carrying the parent's velocity, and each with a freshly generated collider — so the solver can now drive the two halves apart.

## Frame placement

The split test runs in the after-CA portion of the master frame loop ([00](00-architecture.md)), after every removal path for the frame has applied its shape-mask edits and raised the flag, and before the post-simulation collider-regeneration and solver passes. The ordering matters: all destruction for the tick is reconciled into the shape mask first, the split decision is made once on the settled mask, and only then does collider regeneration ([05](05-pixel-to-body.md)) and the solver step act — on either the surviving connected body or the freshly spawned fragments, never on a half-updated shape.

## Degenerate cases summary

| Component count | Body identity | Grid effect | Collider |
|---|---|---|---|
| 0 | Despawned, removed from persistence. | Blitted pixels lifted out. | — |
| 1 | Preserved unchanged. | Unchanged. | Regeneration requested ([05](05-pixel-to-body.md)). |
| N > 1 | Parent despawned; N new bodies spawned. | Parent pixels cleared; each fragment re-blitted. | One generated per fragment; fragments that fail to mesh are dropped. |

## Side notes / observations / complaints

- **"Connected component" labeling reachable by two names.** The source labels via union-find (disjoint-set with path compression and union-by-rank), but the public function and its callers reason purely about the *partition* it produces, so I specified the result as a flood fill — the form a reader is most likely to reimplement and the one whose 4-connectivity is most visible. Either algorithm yields the identical partition; I called this out in the doc rather than prescribing union-find as if the data structure were load-bearing. It is not.
- **The minimum-size handling is implicit, not a named threshold.** There is no explicit "fragments smaller than K pixels are discarded" constant. Tiny fragments vanish only as a side effect of the contour pipeline ([05](05-pixel-to-body.md)) failing to produce a valid collider — the fragment is skipped when collider generation returns nothing. I documented it as such. If [05](05-pixel-to-body.md) ends up specifying an explicit minimum cluster size, that is its canonical home and this doc should reference it rather than restate; right now neither doc exists on disk yet, so the cross-reference is forward-looking.
- **Sibling docs do not yet exist on disk.** At the time of writing, `docs/spec/` contained only the anchor content supplied in the brief; `05-pixel-to-body.md`, `06-body-feedback.md`, and `08-detonation.md` are not yet written. I linked to them by the canonical filenames the README reading-order table assigns, so the cross-links resolve once those files land. Three facts I lean on are owned by those neighbours and only referenced here: how the shape-modified flag is raised and how destruction is read back ([06](06-body-feedback.md)), how a collider is derived from a cluster and any minimum-size rule ([05](05-pixel-to-body.md)), and the blast removal path ([08](08-detonation.md)). If any of those docs name these concepts differently, the terms here should be reconciled to theirs.
- **World-position preservation is exact only up to rounding.** The fragment centroid is computed in continuous local coordinates and mapped through the parent's transform, while the underlying pixels are integer-addressed; the overlay is therefore correct to within sub-pixel rounding, which I stated rather than overclaiming pixel-perfect identity. The rotation inheritance is what makes this hold for rotated bodies — dropping it would correctly place only axis-aligned fragments.
- **Detonation feeds this system but is sequenced just before readback, not after.** In the after-CA chain the blast runs ahead of the destruction readback, so blast-cleared cells reach the split test through the same flag as CA destruction. This is a sequencing fact owned by [08](08-detonation.md); I mention it only to justify listing the blast as one of the three convergent removal paths.
