# 09 — Rendering

This document covers how the world and its bodies reach the screen. It is orthogonal to the simulation: nothing here changes a cell, and the simulation never reads anything defined here. The renderer's job is to take the grid that documents [01](01-world-grid.md)–[08](08-detonation.md) produce and draw it pixel-for-pixel, deriving each cell's final color on the GPU from two small inputs — a per-cell index and a shared palette — so the CPU never assembles RGB images.

The design has three moving parts, each a separate section below: an **index texture** per chunk that mirrors the chunk's cell buffer, a **palette lookup-table texture** shared by all chunks, and a **shader** that turns the first into color through the second. A body's pixels are not drawn separately — they are written into the grid before the simulation step ([06](06-body-feedback.md)) and ride along inside the same index texture, so this document treats them only where their rendering differs from terrain. The final section covers the integer world-to-screen mapping that keeps one world cell aligned to a whole block of screen pixels.

## The index-texture color model

The renderer never stores final RGB for the world. Each chunk owns one GPU texture whose texels are a byte-for-byte copy of that chunk's cell buffer — the same four bytes per cell defined in [00](00-architecture.md#data-model). The texture is a four-channel 8-bit *unsigned-integer* texture (not a normalized color texture): the shader reads the raw byte in each channel as an integer index, never as a 0–1 color component. The four channels carry exactly the cell's four fields.

| Channel | Field | Meaning at render time | Source |
|---------|-------|------------------------|--------|
| 0 | `material` | Selects which material's gradient to read. Index `0` is void. | [02](02-cellular-automata.md) — material registry |
| 1 | `color` | Per-cell shade index into that material's 8-entry gradient. | [02](02-cellular-automata.md) — assigned when a cell is placed |
| 2 | `damage` | Carried in the texel but not consumed by the base shader. | [01](01-world-grid.md) / [08](08-detonation.md) |
| 3 | `flags` | Carried in the texel but not consumed by the base shader. | [00](00-architecture.md#data-model) — cell flags |

Only the first two channels drive the base shading; `damage` and `flags` are present because the whole 4-byte cell is uploaded verbatim, and they are available to any effect shader that wants them. The cell's `color` index is *not* a color — it is a position along the material's surface-to-deep gradient, and its origin (how the simulation chooses it when a cell is created) is owned by [02](02-cellular-automata.md). The renderer only reads it.

This is the central economy of the model: the per-cell payload is two indices, and the actual colors live once, in the palette, not once per cell.

## The depth-gradient palette

Every material carries an **8-entry color gradient** running from a *surface* shade (entry 0) to a *deep* shade (entry 7). Indexing this gradient by a per-cell `color` value is what gives terrain its layered, shaded look — a band of soil is not a flat brown but a spread of browns, lighter where cells happened to draw a low shade index and darker where they drew a high one, so cut faces and slopes read as depth rather than as a solid fill.

```
material gradient (8 entries)

entry:   0      1      2      3      4      5      6      7
        surface ───────────────────────────────────────► deep
        lightest                                    darkest
```

All materials' gradients are packed end-to-end into one shared **palette lookup-table texture**: a `256×1` normalized sRGB color texture. Material *m*'s eight entries occupy palette slots $8m \ldots 8m+7$, so the table holds up to 32 materials before it is full ($256 / 8$). This packing is the single contract between the simulation's material registry and the renderer; the palette texture is rebuilt from the registry whenever the registry's colors change.

$$\text{palette slot}(m, e) = 8m + e \qquad e \in [0, 7]$$

The palette is also the place where **transparency** lives. A palette entry is RGBA, and its alpha is honored by the draw (the chunk quad blends rather than writing opaque). Void's gradient is fully transparent (alpha 0), so empty space shows whatever is behind the world rather than a flat color. A semi-transparent material — a liquid, say — carries a partial alpha in its gradient entries, and that alpha rides through the lookup unchanged, so the cell blends over the background by exactly the amount the material's palette specifies. Alpha is therefore a property of the material's palette, not a separate per-cell field.

## From cell to pixel: the GPU data path

A chunk is drawn as a single textured quad sized to the chunk's cell dimensions, with its origin at the bottom-left corner so chunks tile at exact integer offsets with no center-offset rounding (Y-up, per [00](00-architecture.md#conventions)). The fragment shader runs once per screen pixel covered by that quad and resolves color in four steps: locate the cell under this fragment, read its two indices from the index texture, compute the palette slot, and sample the palette.

```mermaid
flowchart LR
  subgraph CPU["CPU — per dirty chunk"]
    CB[("Chunk cell buffer<br/>4 bytes/cell")]
    DU["Dirty upload:<br/>re-copy whole buffer<br/>when the chunk is dirty"]
    CB --> DU
  end
  subgraph GPU["GPU — per screen pixel"]
    IT[("Index texture<br/>integer, 4 ch.<br/>material·color·damage·flags")]
    SH["Fragment shader"]
    PAL[("Palette LUT texture<br/>256×1 RGBA sRGB")]
    OUT([Screen pixel])
    IT -->|"textureLoad(cell)"| SH
    PAL -->|"sample(slot)"| SH
    SH --> OUT
  end
  DU -->|upload| IT
```

The shader's index-to-color resolution, given a cell with material index $m$ and per-cell shade index $c \in [0,255]$:

The fragment's quad UV is mapped to integer cell coordinates and the cell is fetched by integer load (no filtering), so each cell maps to a crisp block of output rather than a blurred sample. The UV is clamped just inside the far edge so the fragment at UV $= 1$ does not read one cell past the texture.

The 8-bit per-cell shade index is quantized down to the gradient's 8 entries by a proportional map, then offset into the material's block:

$$e = \left\lfloor \frac{7c}{255} \right\rfloor \qquad \text{slot} = 8m + e$$

The palette is then sampled at the center of slot $\text{slot}$ along the $256$-wide table:

$$u = \frac{\text{slot} + 0.5}{256}$$

The sampled RGBA — including its alpha — is the fragment's output color. There is no dithering and no quantization beyond the $c \mapsto e$ step above; the reference's dithering and nearest-color machinery belong to an *offline* path (mapping arbitrary RGB art into the palette when assets load), not to this per-frame render path, and are out of scope here.

## Dirty-region upload

The index texture must track the cell buffer, but re-uploading every chunk every frame would waste bandwidth on a world that is mostly asleep. Upload is therefore gated on the **dirty set** the simulation already maintains ([03](03-parallel-scheduling.md)): a chunk is re-uploaded only when its cells changed since the last upload.

- The unit of upload is the **chunk**. A chunk that the simulation marked dirty this frame has its entire cell buffer copied into its index texture; a chunk that is clean is skipped entirely.
- A chunk is a candidate for upload only when it is resident, seeded, and has both an index texture and a draw material — i.e. it is actually on screen and ready to draw.
- After a chunk is uploaded, its dirty mark is cleared, so a settled region uploads once and then stays quiet until the simulation wakes it again.

This couples rendering to the same sleep/wake economy as the simulation: the dirty rectangles that let tiles stop simulating ([01](01-world-grid.md)) are the same signal that lets chunks stop uploading. The reference re-copies the whole chunk buffer on any change rather than tracking a sub-rectangle within the chunk; a finer-grained re-implementation could upload only the chunk's dirty sub-rectangle, but the coarser whole-chunk copy is correct and is what the reference does.

## Body rendering

A pixel body is **not** drawn as its own transformed quad. The frame loop blits each body's pixels into the world grid before the simulation step and lifts them back out after ([00](00-architecture.md#the-master-frame-loop), [06](06-body-feedback.md)), tagging each written cell with the *belongs-to-a-pixel-body* flag. While a body's pixels are resident in the grid they are ordinary cells as far as the renderer is concerned: they sit in the chunk's cell buffer, they ride into the index texture on the next dirty upload, and they are shaded through the same material gradient as terrain. Bodies thus render "for free" — the renderer has no body-specific code path, no per-body texture, and no per-body draw call.

Two consequences follow from this choice:

- A body's on-screen position is wherever its pixels were *written* during the blit, which is the body's solver transform sampled that frame. The renderer does not re-read the transform; it draws whatever the blit left in the grid.
- A body's pixels enter the index texture through the same dirty-upload gate as everything else, so a moving body keeps the chunks it overlaps dirty, and those chunks re-upload each frame the body is in motion.

The alternative — keeping body pixels out of the grid and drawing each body as a separate transformed, palette-shaded quad — is a viable design and would decouple body motion from chunk re-upload, but it is explicitly *not* what the reference does, and adopting it would require the renderer to grow the per-body draw path the blit approach avoids.

## World-to-screen mapping

The world is rendered at an exact integer ratio of world cells to screen pixels so that one cell is always a whole, axis-aligned block of screen pixels — never a fractional or filtered smear. This is achieved with an intermediate **low-resolution render target** rather than by scaling the world quads directly:

1. The scene is drawn once into a virtual render target whose resolution is the logical pixel resolution — sized so that **one world cell maps to exactly one texel** of the target. The scene camera is positioned so its world extent equals the target's cell extent, giving a true 1 cell ↦ 1 texel correspondence with no scaling at this stage.
2. That low-resolution target is then blitted to the actual window with nearest-neighbor sampling, scaling each target texel up to an integer block of screen pixels.

Abstractly, the chain is one world cell ↦ one render-target texel ↦ an $N \times N$ block of screen pixels, where $N$ is the integer up-scale from logical resolution to window resolution. Because the up-scale is a separate nearest-neighbor blit, the world itself is always rasterized at its native cell grid and the only resampling is a clean integer magnification — the source of the "pixel-perfect" look.

The logical resolution is chosen one of two ways: a fixed virtual vertical resolution (width derived from the window's aspect ratio), or a fixed world-units-per-cell value from which the resolution is derived. Both resolve to the same invariant: an integer number of world cells across the target, each one texel wide.

This indirection also enables smooth sub-cell camera motion without breaking the integer grid: the render target is allocated a small margin of extra cells on every side, the scene camera is *snapped* to whole-cell positions so the grid never shifts mid-texel, and the leftover fractional movement is applied as a sub-pixel offset when the target is blitted to the window. The grid stays pixel-locked while the view still pans continuously. The camera as a gameplay control — what drives that motion, panning, zoom — is out of scope; only the cell-to-pixel mapping is rendering's concern. Coordinate conventions (Y-up, origin, world-to-chunk decomposition) are owned by [00](00-architecture.md#conventions).

## Side notes / observations / complaints

- **The 16 MB RGB→index LUT is not on the render path.** The palette module also builds a 16-megabyte lookup table mapping any 24-bit RGB to its nearest palette index (with optional OkLab/HSL distance and 2×2 Bayer dithering), cached to disk and built asynchronously. This is purely an *authoring/import* tool — it palettizes arbitrary sprite art into the 256-color palette when assets load. It never runs per frame and plays no role in drawing the world, so I deliberately kept it out of the per-frame data-path section. A re-implementation can ship the runtime renderer with no RGB→index machinery at all; it only needs it if it wants to import non-palettized art.

- **`damage` and `flags` are uploaded but unused by the base shader.** The whole 4-byte cell is copied into the index texture, so two of the four channels are dead weight on the GPU for the base material shader. This is a reasonable simplicity/bandwidth trade (one `memcpy` of the buffer vs. a packing pass that strips two channels), and it leaves the door open for effect shaders that read `damage` (cracks, scorching) or `flags` (burning glow) without changing the upload path. Worth calling out only so a re-implementer does not assume the index texture is a tightly-packed 2-channel format — it is the cell buffer, verbatim.

- **Whole-chunk upload is the coarsest correct granularity.** The dirty gate is per-chunk, and a dirty chunk re-uploads its entire cell buffer even if one cell changed. The simulation already tracks dirty rectangles at the tile level ([01](01-world-grid.md)), so the information to upload only a sub-rectangle exists and is unused here. For a 512×512 chunk that is up to 1 MB re-copied for a single changed cell. Probably fine in practice (a chunk with one changed cell is rare; active chunks usually have many), but it is the obvious first place to look if upload bandwidth ever becomes a bottleneck.

- **Body rendering correctness is entirely inherited from the blit.** Because bodies render only by being present in the grid, any bug in the blit/clear/readback dance ([06](06-body-feedback.md)) shows up directly as a visual artifact (ghost pixels left behind, bodies one frame stale, two bodies fighting over a cell). The renderer has no independent notion of where a body is, so there is nothing here to cross-check against — the negative space is that the renderer *cannot* catch a blit bug, by design.
