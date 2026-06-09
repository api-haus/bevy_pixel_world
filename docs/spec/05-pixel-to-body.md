# 05 — Pixels → rigid body

A rigid body in the solver needs a polygonal collision shape, but a pixel body and the terrain are both stored as occupancy — a grid of cells that are either filled or empty ([00](00-architecture.md#data-model)). This document is the bridge between those two representations: the **contour pipeline** that turns a cluster of pixels into a set of triangles the rigid-body solver can collide against. It is the first of the three coupling mechanisms named in the architecture map ("pixels → collider"), and it runs in the post-simulation phase of the master frame loop, after the cellular automaton has settled for the tick.

The pipeline has four stages, applied in order to one pixel cluster:

```mermaid
flowchart LR
  P["Pixel cluster<br/>(occupancy grid)"]
  M["1 · Marching squares<br/>dense per-pixel outline"]
  S["2 · Simplification<br/>sparse polygon"]
  T["3 · Triangulation<br/>triangle set"]
  C["4 · Collider<br/>solver collision shape"]
  P -->|"~909 vertices"| M
  M -->|"~909 vertices"| S
  S -->|"~198 vertices"| T
  T -->|"~130 triangles"| C
```

The vertex and triangle counts annotating the arrows are from the reference design's worked example (a pixel-art tree): marching squares traces an outline of roughly **909** boundary vertices, simplification reduces that to roughly **198** polygon vertices, and triangulation produces roughly **130** triangles. The reductions are the reason the pipeline has four stages rather than feeding the raw per-pixel outline straight to the solver — a collider with 909 vertices per body is far more contacts than a physics solver can afford, and almost all of that detail is the staircasing of a pixel grid rather than real shape.

## The two callers

The same pipeline serves two distinct callers, which differ in what they feed in and what they keep out the far end. The stages are identical; only the source grid and the final product differ.

| Caller | Source occupancy | Coordinate frame | Final product |
|--------|------------------|------------------|---------------|
| **Terrain meshing** | A tile of the world grid, sampled solid-vs-not with a one-pixel border ([§ Stage 1](#stage-1--marching-squares)). | World coordinates. | A cached per-tile mesh holding both the simplified polylines and the triangle set. |
| **Pixel-body collider** | A body's shape mask ([00](00-architecture.md#data-model)), padded with a one-pixel empty border. | Body-local, then offset by the body's origin. | A compound collision shape — one triangle shape per triangle — handed to the solver. |

Both callers run all four stages. The split matters for two reasons covered later: terrain is meshed lazily and cached per tile ([§ Where and when it runs](#where-and-when-it-runs)), whereas a body's collider is re-derived as a unit whenever the body changes ([§ Re-derivation on pixel loss](#re-derivation-on-pixel-loss)); and terrain that is only collided *against* could stop at stage 2, an optional saving discussed in [§ Static collision](#static-collision-the-hollow-body-optimization).

## Stage 1 — Marching squares

The input is a **binary occupancy grid**: each cell is `true` if it is a collision pixel and `false` otherwise. For terrain a pixel counts as a collision pixel when it is non-void, is not currently a blitted body pixel, has a *solid* or *powder* physics state, and is not flagged *falling* — settled powder forms a collision surface, but liquids, gases, and pixels mid-fall do not. For a pixel body the mask itself is the occupancy directly.

The grid is sampled with a **one-pixel border** around the region of interest, and the outermost ring of that border is forced empty before extraction. For a tile the sampled region is therefore $34\times34$ (the $32\times32$ tile plus one border pixel on each side, reading into neighbouring tiles), and a body's mask is padded to width-plus-two by height-plus-two. The forced-empty border guarantees that a shape touching the edge still produces a *closed* outline rather than a polyline that runs off the grid — and, for tiles, the one-pixel overlap into neighbours lets adjacent tiles' contours meet at the shared edge.

### Case classification

Marching squares slides a $2\times2$ window over the grid. Every interior grid vertex is the centre of one window whose four samples are the cells diagonally around it: bottom-left, bottom-right, top-left, top-right. Each of the four is one bit, and the four bits form a **case index** in $[0,15]$:

$$
\text{case} \;=\; b_{tl} \;+\; 2\,b_{tr} \;+\; 4\,b_{bl} \;+\; 8\,b_{br}
$$

where each $b$ is $1$ if that corner is a collision pixel and $0$ otherwise. The bit assignment — top-left in the low bit, then top-right, bottom-left, bottom-right — is the reference's own ordering and must be reproduced exactly, because the lookup table that follows is indexed by it. A re-implementation that assigns the bits in a different order must permute the table to match.

The case index selects 0, 1, or 2 boundary **segments** from a fixed 16-entry table. Each segment runs between edge-midpoints of the window, separating filled corners from empty ones. The cell-local coordinate frame places the window corners at $(0,0)$, $(1,0)$, $(0,1)$, $(1,1)$ with the $Y$ axis pointing up ([00](00-architecture.md#conventions)), so edge midpoints fall at the half-coordinates $0.5$.

```mermaid
flowchart LR
  subgraph C0["case 0 — empty"]
    direction TB
    z["no segment"]
  end
  subgraph C1["case 1 — tl only"]
    direction TB
    a["left-mid → top-mid"]
  end
  subgraph C3["case 3 — top row"]
    direction TB
    b["left-mid → right-mid"]
  end
  subgraph C6["case 6 — saddle (tr+bl)"]
    direction TB
    c["two segments,<br/>opposite corners"]
  end
  subgraph C15["case 15 — full"]
    direction TB
    d["no segment"]
  end
```

The fully-empty case (0) and fully-filled case (15) emit nothing — they are interior, not boundary. The two **saddle** cases, where the two filled corners are diagonally opposite (case 6 = top-right + bottom-left, case 9 = top-left + bottom-right), emit two separate segments, one per filled corner; the reference resolves the ambiguity by always separating the diagonal corners rather than joining them. Every other case emits exactly one segment. The complete correspondence is:

| Case | Filled corners | Segments emitted |
|------|----------------|------------------|
| 0 | none | 0 |
| 1, 2, 4, 8 | one corner | 1 (cuts that corner off) |
| 3, 12 | one horizontal edge | 1 (horizontal) |
| 5, 10 | one vertical edge | 1 (vertical) |
| 7, 11, 13, 14 | three corners | 1 (cuts the empty corner off) |
| 6, 9 | two diagonal corners | 2 (one per corner) |
| 15 | all four | 0 |

### Connecting segments into polylines

The per-window segments are emitted independently and must be stitched into closed loops. Each segment endpoint lands on an exact half-integer grid position, so endpoints are made into integer keys (by doubling and rounding) and indexed in a map from key to the segments touching it. Traversal then walks the chain: start at any unused segment, append its vertices, look up the segment sharing the current endpoint, and continue until the walk returns to the start or runs out of unused segments. A loop whose first and last vertices coincide has the duplicate closing vertex dropped. Chains too short to bound an area (fewer than three vertices) are discarded.

The result of stage 1 is a set of **closed polylines** in the caller's coordinate frame, one per connected boundary (a shape with holes yields an outer loop plus one loop per hole). This is the dense, per-pixel outline — the ~909-vertex ring that hugs every pixel edge in a staircase.

### Recipe — occupancy grid to closed contours

The whole of stage 1 is two passes: an emission pass that turns each window into loose segments, and a stitching pass that joins those segments into oriented loops.

**1. Build the bordered occupancy grid.** Allocate a grid two cells wider and two cells taller than the region of interest. Copy each region cell's collision bit into the grid offset by one in each axis, so the region occupies the interior and a one-cell margin surrounds it. Force the entire outer ring — first and last row, first and last column — to empty. This is the canonical home of the one-pixel-border convention ([§ Stage 1](#stage-1--marching-squares)); the forced-empty ring is what guarantees a shape touching the region edge still closes into a loop instead of running off the grid.

**2. Emit segments, one window at a time.** Slide the $2\times2$ window over every interior grid vertex: for a grid of width $W$ and height $H$, iterate the window's lower-left corner over $cx \in [0, W-2]$ and $cy \in [0, H-2]$. Sample the four corners in the fixed order and compute the case index with the formula already given ([§ Case classification](#case-classification)):

```
for cy in 0 .. H-1:
  for cx in 0 .. W-1:
    bl = solid(cx,   cy)
    br = solid(cx+1, cy)
    tl = solid(cx,   cy+1)
    tr = solid(cx+1, cy+1)
    case = tl | (tr << 1) | (bl << 2) | (br << 3)
    for seg in EDGE_TABLE[case]:          # 0, 1, or 2 entries
      emit segment with both endpoints placed at
        (cx - border) + seg.local_x,  (cy - border) + seg.local_y
```

Each table entry's endpoints are the cell-local half-coordinates from [§ Case classification](#case-classification); adding the window's lower-left corner and subtracting the one-cell border offset places the segment in the caller's coordinate frame. The two saddle cases (6 and 9) are the only entries with two segments, and they are resolved by always cutting off the two diagonal filled corners separately rather than bridging them — case 6 emits the segment by the bottom-left corner and the segment by the top-right corner as two independent pieces, and case 9 does the same for its top-left and bottom-right corners.

**3. Index every endpoint by an integer key.** Every emitted endpoint sits on an exact half-integer position, so a key that is exact and hashable is obtained by doubling each coordinate and rounding to the nearest integer ($\text{key}(v) = (\operatorname{round}(2 v_x),\ \operatorname{round}(2 v_y))$). Build a hash map from key to the list of segments touching it, recording for each whether that endpoint is the segment's start or its end. Two segments meet exactly when they share a key, so this map is the adjacency used by the walk.

**4. Walk each chain into a loop.** Mark all segments unused. Repeatedly pick the lowest-indexed unused segment and walk from it:

```
polyline = []
current = start segment;  enter_from_start = true
loop:
  mark current used
  append current's two endpoints in traversal order
    (start then end if enter_from_start, else end then start;
     append only the second endpoint once the polyline is non-empty)
  key = key(last appended vertex)
  next = first unused segment in adjacency[key]   # may not exist
  if next is none: break
  current = next.segment;  enter_from_start = next.is_start
```

The walk follows shared endpoints until it returns to its start (no further unused neighbour) or the chain dead-ends. When the first and last vertices coincide (closed loop, detected within a small tolerance), drop the duplicated closing vertex. Keep the polyline only if it has at least three vertices; shorter chains cannot bound an area and are discarded.

**5. Separate independent loops.** Because the walk consumes segments and only ever starts from an unused one, each pass over the unused set yields one connected loop and the next pass yields the next. A shape with holes therefore emerges naturally as several polylines from one grid: the outer boundary is one loop and each hole is another, each closed in its own right.

**Orientation is not enforced and is not relied on downstream.** The walk emits each loop in whatever direction it happened to traverse; there is no clockwise/counter-clockwise normalization step. Stage 3's interior test is a parity (odd-crossing) test that is independent of winding ([§ Stage 3](#stage-3--triangulation)), so the contour's winding is free — a re-implementation need not normalize it.

**Worked illustration.** Take a single filled pixel at interior grid cell $(c, r)$ with everything else empty. Four windows touch it, each seeing exactly one filled corner, so each emits one corner-cutting segment: the window below-left emits the segment by its top-right corner, the window below-right emits the segment by its top-left corner, and the two upper windows mirror those. The four segments share endpoints at the four edge-midpoints around the pixel, so the walk stitches them into a four-vertex diamond — the smallest closed contour the pipeline can produce.

## Stage 2 — Simplification (Douglas–Peucker)

Each polyline is reduced to a sparse polygon by the **Douglas–Peucker** algorithm, which discards vertices that lie within a tolerance $\varepsilon$ of the line they sit on and keeps the vertices that define corners. Long straight runs of the pixel staircase collapse to a single edge; genuine corners of the shape survive. The reference's default tolerance is one pixel for terrain tiles and half a pixel for body colliders.

### The recursive criterion

The core operates on an *open* polyline with fixed first and last endpoints. For every interior vertex it measures the perpendicular distance to the chord joining the two endpoints, where the distance from a point $p$ to the segment from $a$ to $b$ is the length of the rejection of $p-a$ from the segment direction, clamped so the foot of the perpendicular stays on the segment:

$$
t \;=\; \operatorname{clamp}\!\left(\frac{(p-a)\cdot(b-a)}{\lVert b-a\rVert^{2}},\,0,\,1\right)
$$

$$
d(p,\,a,\,b) \;=\; \big\lVert\, p - \big(a + t\,(b-a)\big) \,\big\rVert
$$

Let $p^\*$ be the interior vertex of greatest distance $d^\*$. The recursion then branches:

1. If $d^\* > \varepsilon$, the vertex $p^\*$ is a real feature: keep it, and recurse independently on the two sub-polylines $[a \ldots p^\*]$ and $[p^\* \ldots b]$, concatenating the results.
2. If $d^\* \le \varepsilon$, every interior vertex is within tolerance of the chord: discard them all and keep only the two endpoints $a$ and $b$.

### Closing the loop cleanly

Applied naïvely, a recursion anchored at an arbitrary start/end vertex of a *closed* loop leaves an artefact there. The reference avoids this by choosing the two anchors deliberately: it finds the pair of vertices furthest apart in the polyline, splits the loop into two open halves at those anchors, simplifies each half, and rejoins them — removing the duplicated anchor vertices at the seam. The two extremal anchors are guaranteed to be real corners, so no feature is lost at the join. Polygons that fall below three vertices after simplification are dropped.

Stage 2 outputs one sparse closed polygon per polyline — the ~198-vertex shape, down an order of magnitude from the marching-squares outline while preserving the silhouette.

### Recipe — simplifying one closed loop

The closed-loop procedure wraps the open-polyline recursion: anchor the loop at two real corners, cut it into two open halves there, run the recursion on each, and sew the halves back together without the doubled anchors.

**The open recursion.** Given an open polyline with first vertex $a$ and last vertex $b$, this is the core that everything else calls. It keeps a vertex only when that vertex defines a corner the chord between $a$ and $b$ cannot represent within tolerance:

```
simplify_open(poly, ε):
  if poly has 2 or fewer vertices: return poly unchanged
  a = poly.first;  b = poly.last
  for each interior vertex p:                 # skip a and b
    d = perpendicular distance from p to chord a→b   # § The recursive criterion
  let p* be the interior vertex of greatest d, at index m
  if d(p*) > ε:
    left  = simplify_open(poly[0 .. m], ε)    # inclusive of m
    right = simplify_open(poly[m .. end], ε)  # inclusive of m
    drop the last vertex of left (it duplicates right's first), then
    return left followed by right
  else:
    return just [a, b]                        # discard all interior vertices
```

The distance $d$ is the clamped point-to-chord distance the document already gives ([§ The recursive criterion](#the-recursive-criterion)); comparing its square against $\varepsilon^2$ avoids the square root. The two branches are the whole algorithm: a vertex farther than $\varepsilon$ from the chord is a real feature, so it is kept and each side of it is simplified independently; if even the farthest interior vertex is within $\varepsilon$, the entire interior collapses to the single chord.

**Closing the loop.** A closed loop has no natural first and last vertex, and anchoring the recursion at an arbitrary seam leaves an un-simplified artefact there. Choose the anchors deliberately instead:

1. **Find the two anchors.** Scan all vertex pairs and take the pair $(i_1, i_2)$ of greatest separation (compare squared distances). The two extremal vertices of a loop are necessarily real corners, so anchoring there loses no feature.
2. **Split into two open halves at the anchors.** With the anchors ordered so $i_1 < i_2$, the first half is the contiguous run $[\,i_1 \ldots i_2\,]$ and the second half is the wrap-around run $[\,i_2 \ldots \text{end}\,]$ followed by $[\,\text{start} \ldots i_1\,]$. Each half is an open polyline that begins and ends on an anchor; together they cover the loop, and each anchor appears as an endpoint of both halves.
3. **Simplify each half** with the open recursion above.
4. **Rejoin and drop the duplicated anchors.** Each half ends on the anchor the other half begins with. Drop the last vertex of each simplified half — these are the two duplicated anchors — and concatenate. The result is one closed polygon with each anchor present exactly once.

A loop of three or fewer vertices is already minimal and is returned unchanged. After simplification, any polygon left with fewer than three vertices is dropped, since it can no longer bound an area.

## Stage 3 — Triangulation

The simplified polygon is filled with triangles, which become the actual collision geometry; the polygon outline alone is a curve, and the solver needs area. Any triangulator that satisfies the stage's contract works — partition the polygon interior into non-overlapping triangles whose union is the polygon — so ear clipping or any equivalent method may be used. One good choice is a **constrained Delaunay triangulation**: the polygon's vertices are inserted as sites, the polygon's edges are added as *constraints* the triangulation may not cross, and the mesh is taken from the resulting faces; it has the advantage of producing well-shaped (non-sliver) triangles.

A constrained Delaunay triangulation fills the *convex hull* of the sites, so for a non-convex polygon it also produces triangles outside the true shape, which must be culled. The reference culls by an **interior test on each triangle's centroid**: a triangle is kept only if its centroid lies inside the polygon. The point-in-polygon test is the standard ray-cast — count how many polygon edges a ray from the point crosses; an odd count means inside:

$$
\text{inside}(p) \;\equiv\; \Big(\sum_{i} \big[\, \text{edge}_i \text{ crosses the rightward ray from } p \,\big]\Big)\ \text{is odd}
$$

Before triangulating, the polygon is validated — it must have at least three vertices and no self-intersecting edges (checked by testing every pair of non-adjacent edges for crossing); a self-intersecting polygon is rejected and contributes no geometry. Degenerate triangles of near-zero area are discarded when the triangles are converted to collider shapes, because a zero-area triangle has no well-defined normal and destabilises the solver's contact generation.

### Recipe — triangulate then cull the exterior

The constrained triangulation fills the convex hull of the vertices, which for a non-convex shape covers area outside the true polygon; the cull removes exactly the triangles that fall outside.

1. **Reject early on size.** A polygon with fewer than three vertices yields no triangles. A polygon with exactly three vertices is already a single triangle and is returned as such — no triangulation needed.
2. **Validate.** Confirm the polygon has at least three vertices and no self-intersection. The self-intersection test compares every pair of non-adjacent edges for a proper crossing (a crossing that does not merely share an endpoint); any crossing rejects the polygon, which then contributes no geometry.
3. **Insert the vertices as sites.** Add each polygon vertex into the triangulation as a site, keeping a handle for each so the resulting triangle corners can be mapped back to polygon indices.
4. **Add the polygon edges as constraints.** For each consecutive vertex pair, including the closing pair from the last vertex back to the first ($i \to (i+1) \bmod n$), add a constraint edge the triangulation may not cross. Constraints between identical vertices that the triangulator cannot honour are simply skipped. The constraints force the polygon boundary to appear as edges of the mesh, so no triangle straddles the outline.
5. **Take every interior face and cull by centroid.** Walk the triangulation's faces. For each, compute the centroid as the average of its three corner positions and apply the odd-crossing point-in-polygon test from [§ Stage 3](#stage-3--triangulation) to that centroid. Keep the triangle only if its centroid lies inside the polygon; discard it otherwise. Because a constrained edge separates interior from exterior, every triangle lies wholly inside or wholly outside the polygon, so the centroid is a faithful representative — an inside centroid means an inside triangle.

```
triangulate(polygon):
  if n < 3: return []
  if n == 3: return [ (0,1,2) ]
  if polygon self-intersects: return []
  for each vertex v: insert v as a site, remember its handle
  for i in 0 .. n: add constraint edge (i, (i+1) mod n)
  triangles = []
  for each face of the triangulation:
    c = centroid of the face's three corners
    if point_in_polygon(c, polygon):          # § Stage 3 odd-crossing test
      triangles.append(face mapped back to polygon vertex indices)
  return triangles
```

The surviving triangles, indexed back into the polygon's vertex list, are the collider geometry. The near-zero-area cull noted above happens one step later, when each triangle becomes a solver shape.

Stage 3 outputs the triangle set — the ~130 triangles for the worked example. These triangles *are* the body's collision geometry; nothing further reshapes them.

## Stage 4 — Collider

The triangles become a collision shape in the rigid-body solver. Because the shape is non-convex in general, it is represented as a **compound collider**: one convex triangle shape per surviving triangle, gathered into a single collision shape attached to the body. The body's transform — supplied and integrated by the solver — then positions the whole compound as one rigid piece. For a pixel body the triangle vertices are first shifted from body-local space by the body's origin offset, so the compound is expressed in the body's own frame.

This is the point at which the two simulations finally touch in the collision domain: from here on the solver sees the pixel cluster as ordinary polygonal geometry and resolves contacts against terrain and other bodies without any knowledge of pixels. How each pixel then recovers its position from the body's post-solve transform is the subject of [06](06-body-feedback.md); this document ends at the moment the collider exists.

## The four stages at a glance

| Stage | Input | Output | Worked-example count |
|-------|-------|--------|----------------------|
| 1 · Marching squares | Binary occupancy grid (bordered) | Closed per-pixel polylines | ~909 vertices |
| 2 · Simplification | Per-pixel polylines | Sparse closed polygons | ~198 vertices |
| 3 · Triangulation | Sparse polygons | Interior triangles | ~130 triangles |
| 4 · Collider | Triangles | Compound collision shape | ~130 triangle shapes |

## Where and when it runs

Terrain meshing is not global; it is **lazy, local, cached, and off the main thread.** Four properties together:

- **Per tile.** The unit of meshing is the $32\times32$ tile ([00](00-architecture.md#spatial-hierarchy)) — the same granularity as dirty tracking and scheduling. A tile is the smallest region re-meshed when something changes, and the one-pixel border lets a tile's contour meet its neighbours'.
- **Only near collision query points.** Meshes are generated only for tiles within a proximity radius (a square neighbourhood of tiles, reference default radius 3 → a $7\times7$ block) of designated **collision query points** — entities, typically the player or camera, that mark where colliders are needed. Tiles far from any query point are never meshed, because nothing there can collide with a body.
- **On background tasks.** Each tile's meshing — all four stages — runs as a background task off the simulation thread, so the cost does not stall the frame. A tile being meshed is marked *in flight* so a second task is not dispatched for it; completed tasks are collected in the post-simulation phase and their results inserted into the cache.
- **Cached per tile.** Results live in a per-tile cache keyed by tile position. A tile with a cached mesh (including an empty mesh, cached directly when the tile has no collision pixels) is skipped on subsequent frames. The cache also guards against a stale result: if a tile is invalidated while its task is in flight, the returned mesh is discarded rather than cached.

### The collision-dirty trigger

A tile is re-meshed when it is **collision-dirty**, and that flag is the seam to the cellular-automata half. The flag is *set* during the CA update: whenever a cell swap changes a cell in a way that matters to collision, the cell's tile is marked collision-dirty, and so are the adjacent tiles when the changed cell sits on a tile border (so a neighbour's bordered sample stays correct). The mechanism that sets the flag belongs to the world grid and scheduling documents ([01](01-world-grid.md), [03](03-parallel-scheduling.md)); this document only consumes it. The consumption loop each frame is:

```mermaid
flowchart TD
  D["A tile is collision-dirty<br/>(set by the CA update)"]
  I["Invalidate its cached mesh"]
  Q{"Within a query<br/>point's radius?"}
  E{"Any collision<br/>pixels in the tile?"}
  T["Dispatch background<br/>meshing task (stages 1–4)"]
  M["Empty mesh cached directly"]
  K["Clear the tile's<br/>collision-dirty flag"]
  D --> I --> Q
  Q -->|no| W["Wait — re-meshed only<br/>once a query point is near"]
  Q -->|yes| E
  E -->|yes| T --> K
  E -->|no| M --> K
```

A collision-dirty tile first has its cached mesh dropped; it is then re-meshed only once a query point comes within range, at which point the dirty flag is cleared and a fresh task runs. A tile that goes dirty far from any body therefore costs only the cache eviction until a body approaches.

## Static collision — the hollow-body optimization

The terrain must collide with bodies, so it gets the *same* outline treatment: the world's pixels are traced into colliders too, and a body collides with the world because the world has colliders. Nothing in the world is ever truly static — any pixel can be destroyed — so terrain colliders are derived on demand and re-derived when the pixels change, exactly like a body's.

Two independent optimizations bound the cost:

1. **Mesh only near bodies.** Terrain colliders are generated only where rigid bodies are or are about to be — the proximity-radius gating of [§ Where and when it runs](#where-and-when-it-runs). This is the load-bearing saving: the vast majority of the world, far from any body, is never meshed at all.
2. **Stop terrain at stage 2.** Terrain only needs to be collided *against*, not simulated as a filled shape, so it can stop at the simplified outline — marching squares plus Douglas–Peucker — and collide as a hollow boundary, skipping triangulation. The baseline does not take this saving (it runs all four stages and caches the triangles); branching the pipeline so terrain stops after stage 2 while bodies continue through stage 4 recovers it.

## Re-derivation on pixel loss

A collider is a derived artifact, not an authored one, so it is never edited in place: when the underlying pixels change, the whole collider for that region is thrown away and re-derived from scratch. The rule is blunt — destroying *any one pixel* of a rigid body forces the entire body's outline, triangulation, and solver shape to be recomputed. There is no incremental edit of a collider.

The two callers realize this rule through the same invalidate-then-regenerate path, at their two granularities:

- **Terrain** re-derivation is per tile, driven by the collision-dirty flag above: a changed cell evicts its tile's cached mesh, and the next time a query point is near, the tile is re-meshed.
- **A pixel body's** collider is regenerated as a unit from its shape mask. When the cellular automaton destroys a body pixel ([06](06-body-feedback.md) covers the readback that detects this), the body's mask changes and its compound collider is rebuilt from the new mask. Pixel loss can also *disconnect* a body into pieces; re-deriving the connected components into independent bodies — each of which then runs this pipeline afresh — is [07](07-splitting.md), and a blast that removes many pixels at once is [08](08-detonation.md).

The cost of full re-derivation is the price of keeping the collider exactly faithful to the pixels: there is no drift between what the player sees and what the solver collides against, because the second is always recomputed from the first.

## Side notes / observations / complaints

- **Triangulation method diverges from the talk.** The talk uses poly2tri (a constrained-ear-clipping / sweepline triangulator that fills the polygon directly). The reference uses a *constrained Delaunay* triangulation, which fills the convex hull and then culls exterior triangles by a centroid-in-polygon test. Both meet the stage contract, but they produce different triangle sets and the CDT path does measurably more work (hull triangles that are then discarded). I described the stage generically and named CDT as the reference's choice; a re-implementer is free to use either.
- **The static stages-1–2 optimization is unimplemented.** The talk's headline saving — hollow static bodies using only marching squares + Douglas–Peucker — is not in the reference. The terrain path runs the full four stages and stores triangles. I flagged this explicitly in [§ Static collision](#static-collision-the-hollow-body-optimization) rather than implying parity with the talk.
- **Terrain meshes are computed and cached but appear unused as solver colliders.** In the reference the per-tile `TileCollisionMesh` (polylines + triangles) is consumed only by the debug gizmo renderer; I found no path feeding terrain triangles into the solver as static colliders. Only the pixel-body collider path (gated behind a `physics` build flag) actually constructs solver collision shapes. The pipeline is fully built for terrain but its output is, at HEAD, drawn rather than collided. I wrote the document to the *intended* role (terrain colliders so bodies collide with the world, per the talk and the architecture map) and noted the gap here, since this is design-intent the spec should carry even though the wiring is incomplete in the reference.
- **Two near-identical marching-square grid builders.** Terrain uses a fixed $34\times34$ stack grid; the body collider builds a dynamically-sized grid by the same logic. They share the segment-extraction and connection core but duplicate the bordering/forced-empty handling. A re-implementation should unify these on one bordered-grid abstraction — the rule-of-three threshold is reached (terrain, body, and the shared core all encode the one-pixel border convention).
- **The "Y points up" convention is load-bearing in the case table.** The edge-table segment coordinates and the bottom-left/bottom-right/top-left/top-right sampling order both assume the architecture's Y-up convention. A re-implementation on a Y-down framework must either flip the sampling or flip the table; getting this wrong produces inside-out contours that triangulate to nothing after the centroid cull. Worth a word of caution in any port.
