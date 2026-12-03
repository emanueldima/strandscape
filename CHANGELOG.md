# Changelog

## 2026-12-03

- Request: keep the map point under the mouse fixed while zooming again; the view zoomed from its center.
- Two causes, each with a failing-then-passing test. `Scene::zoom_at` found no anchor where no tile was drawn, which is common since tiles are no longer preloaded; it now uses sea level there. `Mesh::hit` rejected the tiny triangles of tiles from about zoom 7 as parallel to the ray; it now rejects only truly parallel ones. Zooming with the mouse above the horizon stays centered.

- Request: make slope exaggeration depend on the zoom level, interpolated between two configured values.
- `layout.map.terrain.slope_exaggeration` is now `{ min_zoom, max_zoom }` (30 and 5) instead of one number. `TileMeshes::build` interpolates linearly by the tile's zoom, so brightness can step slightly where tiles of different zooms meet. `MIN_ZOOM` and `MAX_ZOOM` moved from `app` to `sculptor` as `pub(crate)`. Added interpolation and validation tests.

- Request: use the new `light-flat` theme, which failed to load, and never need code changes for configuration.
- `config/` moved to `web/config/` and is no longer compiled in. `web/app.js` downloads `config.json` and the two themes it names, and passes them as one JSON text through `WebApp::create` and `App::create` to `config::load(json, kind)`, which validates both themes. A page reload now applies any change. `App` keeps the text to switch themes. `theme::load`, its list of themes, and `ThemeError::Missing` are gone. `light-flat` is the default light theme.
- Tests use the new `config::fixture` with fixed settings, so tuning cannot break them; one test validates the real files.

- Request: use a simple, classic shading formula with the light vector in `config.json`.
- `TileMeshes::build` now computes `ambient + (1 − ambient) × max(0, normal · light)` (Lambert). Land facing the light has exactly its palette color; flat land is about 3% darker on screen than before. In `layout.map.terrain`, `light` (`[east, north, up]`) and `ambient` (0.65) replace `shading_strength`. `slope_exaggeration` is now 10 instead of 57, which softens mountains. Added light-direction and validation tests.

- Request: add a small gray disc for each place with a label.
- City names now stand to the right of a 4-pixel disc at the city's exact position. `scene::MapLabel` gained an optional `dot`, which `Renderer::draw` shows only with its name, and `Anchor` gained `Left`. Waters stay centered without a disc; event places keep their larger discs. Added a disc test.

- Request: make the blue tile outlines and IDs transparent, with separate opacities.
- Themes gained `opacity.tile_outlines` (0.25) and `opacity.tile_ids` (0.5), which replace the alpha of `colors.debug`.

- Request: draw a muted grid of major longitude/latitude lines with configurable density and opacity, and nothing where a tile is missing.
- The new `sculptor::grid` draws 1-pixel lines over the whole world, above all terrain, in the `muted` color. The new `layout.map.grid` in `config.json` sets `step_degrees` (10, must divide 90) and `opacity` (0.25). Added grid and validation tests.

- Request: show the app without waiting for the map.
- `App::create` no longer loads tiles; level 1 tiles load, and are freed, like any other. `TileStore::plan` leaves areas empty where no tile, finer or coarser, is ready. Places outside the drawn tiles stand at sea level, so `sculptor::Config::fallback`, `BuildError::MissingGround`, and `AppError::Geography` are gone. A level 1 tile that fails to load is retried like the others instead of stopping the app. Removed the "Loading map tiles…" message. Extended the planning, eviction, and event-position tests.

- Request: make the shading exaggeration tweakable, with clear names, in `config.json`.
- In `layout.map.terrain`, `slope_exaggeration` (57) replaces `shading_scale`. It is a multiple of the real slope instead of world units per meter, so it no longer depends on the map's size. `shading` became `shading_strength`. The shaded-color test sets both values itself, so tuning the configuration cannot break it.

## 2026-12-02

- Request: smooth the pixelated terrain shading (Gouraud).
- Each terrain triangle had one brightness, which showed as small steps on slopes. `tiles::Terrain` gained `slopes`, the rise at each vertex, computed by the workers and sent with the tile (about 0.5 MB more). `TileMeshes::build` now lights each vertex instead of each face; the shader, GPU vertices, and configuration are unchanged. `Frame::build_terrain` reads the heights into an array once, so slopes add about 7 ms per tile natively instead of 41 ms. Added slope, seam, transfer, and shading tests.

- Request: draw rivers and names from OpenStreetMap (step 3, drawing names without overlaps).
- `scene::Text` gained an optional `MapLabel` (rank and anchor). `Renderer::draw` lays out labels near the screen and shows those chosen by the new, pure `render::labels::select`; hidden labels lose their layout, so they cannot be picked. Sculptor names cities and waters from tiles and gaps. Event place names now follow the same rule, rank by event count, and use the stronger `ink` color. Themes gained `water_label`; `opacity.labels` now fades the other names (light: 0.7 → 0.9). Tiles carry up to 25 names instead of 15. Added selection and ranking tests.

- Request: draw rivers and names from OpenStreetMap (step 2, name data; not drawn yet).
- `tiles::Feature` gained `name` (English, else local Latin) and `rank`. `geography::TileData` carries up to 15 `Label`s per tile: cities, towns, seas, and lakes, most important first. `simplify` drops accents the map font lacks and rejects other scripts, using the new `unicode-normalization` dependency. Added label-selection, font, and round-trip tests.

- Request: draw rivers and names from OpenStreetMap (step 1, rivers).
- The tile workers now also mesh the `waterway` layer. `Terrain::stroke` drapes its lines as ribbons of water, 1/384 of a tile wide and cut at the tile's edges; `geography` adds them to `TileData::water`, so drawing and gap filling are unchanged. Ribbon pieces are convex, so `clip_face` splits them along terrain faces directly; `fill`'s general overlays took up to ten times longer in Wasm. Added a ribbon test.

- Request: stop the map from dropping to level 1 or 2 for a second when panning or zooming out.
- One missing tile made `cover` replace every ready tile around it with a coarse ancestor. `TileStore::plan` now keeps ready tiles, reuses finer ones when zooming out, and returns the remaining `gaps`, replacing the rule that areas sharpen only once complete. `sculptor::Gap` fills each with a piece cut from a ready coarser tile by the new `scene::Mesh::crop`; place and event heights follow the piece. Added `TileInfo::within` and planning and crop tests.

- Request: load tiles in parallel (step 2, several tiles at once).
- `web/app.js` starts `TILE_WORKERS` (3) workers and gives every idle one a tile after each draw. `WebApp.create` and `App::create` take a list of workers. `TileStore` holds the idle `TileLoader`s and the tiles being loaded; `TileStore::next` picks the most urgent tile not requested yet. The four world tiles also load in parallel. Uncached jumps from the world view to level 9 finish about 3 times sooner; the workers' combined memory grows from about 400 MB to 900 MB. Added a request-once test.

- Request: load tiles in parallel (step 1, elevation within a tile).
- `TileSource::fetch_with` downloads a tile's missing elevation grids together through `join_all`, instead of one after another; `fetch` is now an `AsyncFn`. Grids that arrive stay cached when another fails. Added `futures-util`, already in the lockfile, and a failing-then-passing concurrency test.

- Request: zoom past level 2, choosing tile levels from the camera and freeing unused tiles.
- `select_tiles` now returns mixed zooms, finer near the camera, within a tile budget. `TileStore::plan` covers them with ready tiles and lists what to load; areas sharpen one by one instead of waiting for the whole view, replacing the 2026-12-01 rule. `TileStore::evict` and `Renderer::retain_meshes` free the least recently used tiles. The camera reaches level 10 (`MIN_DISTANCE` 0.02) and computes rays without inverting the projection. The worker meshes only the water layer. Water offsets scale with tile size. Added selection, planning, preview, and eviction tests.

- Request: draw heights at their real scale with unchanged colors, and keep events in view when zooming in.
- Sculptor derives the terrain scale from the map; `layout.map.terrain.elevation_scale` became `shading_scale` and affects lighting only. Spheres and tubes carry the part of their height that follows `Camera::lift_scale`, applied when drawing and picking. Panning now slides along the ground instead of the view plane, the near plane follows the zoom, and water sits closer to its terrain. Added failing-then-passing scale, event-visibility, and panning tests; a golden test pins the shaded colors.

- Request: fix the stall while scrolling to zoom.
- Each scroll event tested the cursor ray against every triangle of all active tiles. `Mesh::hit` now first tests the ray against the mesh's bounding box and skips the mesh on a miss. APIs unchanged. Added a failing-then-passing ray/box test.

- Request: draw only visible tiles.
- `scene::Mesh` now computes a private bounding box in `Mesh::new`; `Renderer::draw` skips meshes for which `Mesh::visible` finds the box outside the view. Scene items, picking, and tile loading are unchanged. Added a failing-then-passing culling test.

- Request: replace the debug checkbox with a code constant, exclude inactivity from FPS, and fix the missing polygon count.
- `DEBUG` in `web/app.js` controls the overlay and tile outlines. FPS times each drawn frame until the next animation frame. `make serve` now runs `tools/serve.py`, which sends `Cache-Control: no-cache`; without it, browsers could pair a new page with a cached script that never set the polygon count.

- Request: add a debug checkbox, on by default, for an FPS/draw-time/polygon overlay and blue tile outlines with IDs.
- Sculptor appends outline tubes and an ID label per active tile when `Config.debug` is `Debug::Shown`; `TileInfo::bounds` supplies the edges and `colors.debug` the color. `Renderer::draw` now returns the submitted triangle count. App and web expose `set_debug` and `triangles`; toggling preserves camera and selection. Added bounds and outline tests.

## 2026-12-01

- Request: stop the FPS drop to ~1 when the zoom level changes; move tile loading into a Web Worker.
- Tile fetch, decode, and meshing (0.35–1 s per zoom-two tile natively) now run in `web/tile-worker.js`, a second instance of the same Wasm bundle. `geography::TileLoader` posts `[zoom, x, y]` and decodes the reply; `geography::{encode, decode}` pack `TileData` as length-prefixed native-endian arrays, using new `Mesh`/`Terrain` `encode`/`decode` that keep terrain fields private. `tiles::browser` uses the global `fetch`, since workers have no `window`. `App::create` and `WebApp.create` take the worker. Mesh coloring and GPU upload stay on the main thread. Added round-trip and truncation tests.

- Request: fix the failing `buffered_vertex_at_grid_edge` test (`MissingElevation`).
- Tile preparation now requests elevation tiles for the four pixel centers `Frame::lift` samples around each vertex, including their zero-weight neighbors. Buffered vertices in a neighbor's last pixel column no longer miss the next elevation tile. APIs unchanged.

- Keep the displayed tile set until the entire replacement view is ready. Stage one tile’s meshes and GPU buffers per redraw and reuse them across level changes within the current theme.

- At 2× initial zoom, visible z1 parents switch to z2 when all four children are ready. Each redraw uses the current camera, and zooming out restores the coarse tiles.

- Replaced merged map data with one geography fetch per tile. Sculptor reads shared terrain and water meshes directly and samples marker heights on the active terrain.

- Removed the tile preview switch and overlay. The main view logs visible tile IDs to the debug console when the selection changes.

- Raised the timeline by 4 CSS pixels for clearance above the map credits.

- Moved the map credits to the bottom right with small, muted links in both themes.

- Added a visible tile count and XYZ IDs at `/?tiles`. The selector uses the current camera and the map frame from sculptor while all four tiles stay loaded.

- Replaced the bundled map with the four zoom-one tiles at startup. Geography prepares terrain, water, and place heights once. Removed the static map assets, preparation script, river strokes, and map-mode switch.

- Corrected the inflated FPS reading. The browser now measures animation-frame intervals during interaction, displays CPU draw time separately, and restarts sampling after idle.

- To improve four-tile pan performance, the renderer uploads map meshes on startup and theme changes. The vertex shader projects their world positions using a camera uniform on each draw.

- Added the four-tile world preview at `/?map=tile-z1`. Both previews share a fixed-zoom loader that merges terrain and water and samples place heights from the covering tile.

- Updated the browser FPS counter to exclude time between redraws and retain its last reading while idle.

- Added the requested browser preview at `/?map=tile`. Geography loads world tile 0/0/0 once for terrain, water polygons, and place heights. The preview uses the existing camera and renderer and includes source credits.
- A live preview regression exposed buffered polar features requesting elevations beyond the grid. Tile preparation now requests the same edge samples the mesher uses.

## 2026-11-30

- Request: separate event composition from map preparation before integrating tiles.
- Composer now owns map-independent event/place types and returns ordered events, distinct places, and selection emphasis. App coordinates composer, geography, and sculptor; geography prepares map layers and coordinate-specific ground heights, and sculptor combines both inputs. Moved scene integration checks to app, updated composition/map checks and architecture documentation; bundled map rendering and camera preservation remain.

- Request: remove coastlines and their supporting code.
- Removed the bundled coastline dataset, loading, geography/composition fields, rendering, and width/color settings. Updated river-only checks and documentation; shared river geometry and strokes remain.

- Request: mesh polygon interiors and full-tile terrain at elevation-pixel resolution, sharing terrain triangles with height lookup.
- Added initial regressions for empty-tile elevation coverage and triangle-based point heights; both expose missing behavior before implementation.

- Implemented a pure tile mesher with full-tile indexed terrain, pixel-centered samples, tile-clipped polygon fills, preserved holes and buffered rings, and terrain-face height lookup. Canonical grid crossings and shared integer clipping coordinates align equal-zoom seams; lines split at terrain diagonals. Added `i_overlay` and mesh coverage, subpixel-hole, relief, draping, and seam regressions.

- Documented the mesh and lookup APIs; extended seam checks to matching boundary edges and added zoom-zero, polar, and maximum-zoom coverage checks.

- Request: select tiles from the existing 3D camera while preserving the tile-fetching API.
- Added pure `tile_selection::select_tiles` with an explicit planar map frame, conservative terrain-height bounds, fixed XYZ zoom, and an error on tile-budget overflow. Frustum-guided traversal handles tilted/horizon views and avoids enumerating the target zoom. Added camera coverage, clipping, elevation, boundary, validation, and budget tests; documented the standalone API. Camera, fetching, and rendering behavior are unchanged.

- Request: fetch explicit OSM vector tiles with ground elevation on every vertex, preserve layer names and class/subclass, subdivide long segments, and cache recently used tiles.
- Added a standalone `tiles` API with configurable OpenFreeMap/Mapzen sources, a browser byte-fetching adapter, portable vector/PNG decoding and elevation enrichment, and separate bounded LRU caches for completed tiles and elevation grids. Results share immutable lon/lat/elevation geometry through `Rc`; buffered features fetch neighboring elevation grids, polygon holes survive, and failures return errors. Added fixture and optional live-fetch checks plus the requested subdivision performance reminder.

## 2026-11-18

- Request: preserve the map point beneath the cursor while zooming.
- Browser input now forwards cursor coordinates through web/app to scene surface picking. Camera zoom scales around the nearest visible terrain/water hit, preserving angle and distance limits; a map miss retains centered zoom. Added failing-then-passing water and sloping-terrain regressions for tilted views, viewport shapes, and zoom limits.

- Request: give hovering event dots and tubes the same zoom-independent sizing as places.
- Projected sphere and tube impostors now use CSS-pixel silhouettes with reconstructed shading and surface depth; tubes use perspective-correct centerline depth and rounded ends. Event picking matches the sphere silhouette and surface depth. Set event diameter to 8 px (12 selected) and connection/stem thickness to 2 px. Added failing-then-passing sizing/picking regressions and clipping/coverage checks; updated configuration documentation.

- Request: keep place markers and labels fixed in size through zoom, like coastlines.
- Overlay transforms now project world anchors with rotated CSS-pixel geometry and offsets, retaining map alignment and tilt foreshortening. Picking inverts the same projected bounds. Set disc diameter to 8 px, label font size to 12 px, and gap to 2 px; added failing-then-passing sizing/picking regressions and zoom/offset/clipping coverage. Updated configuration documentation.

- Request: keep map lines constant in thickness and add a top-right FPS counter.
- Added world-positioned strokes with CSS-pixel widths. A pure renderer module clips depth and expands projected segments and round caps through the existing triangle pipeline; coastlines and rivers default to 1 px. Added zoom, rotation, display-scale, clipping, and stroke coverage checks. Browser FPS counts rendered frames every 500 ms, preserving on-demand redraws.

- Request: use a green–yellow–brown–gray-white elevation gradient.
- Added a yellow foothill color and revised the land, highland, and peak colors in both themes. Vertex interpolation now uses four evenly spaced palette stops across 500–4,000 m; updated palette checks and documentation.

- Request: remove terrain isolines.
- Removed contour extraction, cached contour geometry, scene lines, and contour settings/colors. Geography now caches layers by bounds alone; updated terrain checks and documentation.

- Request: soften terrain colors before considering ice coverage.
- Replaced saturated brown with muted tan and added a stone-gray peak color in both themes. Vertex colors blend through three stops at 500, 2,250, and 4,000 m; extended the elevation palette checks. Geometry and lighting are unchanged.

- Request: use brown shades for elevated terrain with per-vertex colors instead of triangle color batches.
- Scene meshes now carry position and color per vertex. Sculptor blends theme land/highland colors from 500–4,000 m and applies face lighting without shade buckets; renderer forwards colors through its existing vertex format and shader. Lake colors and geometry are preserved.

- Request: speed up disc rendering by replacing 24-triangle fans with shader-clipped quads.
- Renderer emits two triangles per disc through the existing plane pipeline, preserving depth, transparency, and layer ordering. Added transformed disc coverage checks; updated the world buffer budget calculation.

## 2026-11-17

- Request: temporarily show the whole world using every sixth elevation row and column.
- Added a validated terrain sampling step through configuration, app, and geography. The unchanged 10-arc-minute source becomes a 361 × 181 grid at load time; all terrain and draped layers share it. Composer temporarily uses global bounds. Added sampling/alignment and drawing-buffer capacity regressions.

- Request: halve coastline thickness, use translucent place discs, bring names closer on their right, and keep places/names above elevations.
- Added a world-positioned overlay layer with matching picking priority. Renderer draws world, alpha-blended places/names, then HUD; text batches follow the same layer order. Coastlines now have independent half-width configuration, place discs use 50% theme opacity, and label spacing is reduced. Added styling, projection, layering, and picking regressions.

- Request: add subtle, real 3D terrain and thin 1 km elevation contours, without a toggle.
- Added a bundled global elevation grid and reproducible NetCDF conversion tool. New `geography::terrain` builds coastline-clipped relief, drapes map layers, and extracts contours from the same triangles. Geography caches the last bounds/interval for scene rebuilds. Composer carries elevations; sculptor batches shaded meshes through the existing renderer and anchors places/stems to terrain while preserving time-only event heights. Added configuration/theme controls and geometry, contour, and integration checks.

- Request: keep selected light-theme events red and make all ordinary event dots blue.
- Added a separate event palette color for 3D and timeline dots, preserving text and dark-theme colors. Restored red selection and added a failing-then-passing regression.

- Request: make light-theme event dots blue.
- Changed selected event dots and their matching timeline label to blue (#2563eb) in the light theme. APIs unchanged.

- Request: remove build.rs.
- Replaced generated theme discovery with explicit dark/light JSON includes in config::theme; removed the build script and updated configuration documentation.

- Request: introduce JSON dark/light themes and general configuration under root `config/`, selected by browser preference through a thin web bridge.
- Added config loaders, named defaults, hex color conversion, validation, and build-time embedding of all theme files. Moved shared layout/sizing out of sculptor and opacity/colors into theme JSON; retained numerical safeguards and depth offsets.
- Moved application orchestration from web to app. Browser preference changes rebuild styled primitives and update page/canvas colors while preserving camera and selection. Added configuration, color, theme geometry, and layout regressions.

- Request: add land fill, lakes, and major rivers.
- Bundled matching Natural Earth v5.1.2 1:110m layers; geography now parses named sources, triangulates polygon holes once with earcutr, and clips fills and lines to map bounds.
- Composer passes layers to sculptor; new decorative scene meshes reuse the existing triangle pipeline. Added muted land, ocean-colored lakes, and thinner blue rivers with round joins, plus geometry and layer regressions.

- Request: remove the map grid.
- Removed grid-line construction and its interval constant from sculptor. APIs unchanged.

- Request: round coastline joins.
- Added coplanar endpoint disks using existing scene dots to fill corner gaps and round exposed ends. APIs unchanged; added a coastline coverage regression.

- Request: make the tubes semitransparent.
- Set event connections and vertical stems to 50% opacity. Enabled alpha blending without depth writes, sorted tubes back-to-front each frame, and drew opaque spheres first. APIs unchanged.

- Request: make the selected event dot red.
- Changed selected map and timeline event dots, plus their matching timeline label, to red.

- Request: add a physical Earth baseline, initially fit all timeline places, and keep the camera still when selecting events.
- Added a pure geography module to parse and clip bundled public-domain Natural Earth coastlines; composer supplies paths and sculptor projects them through the existing scene primitives.
- Fit all timeline locations above the HUD on wide and portrait viewports; event selection preserves the camera while map-place clicks still recenter it. Added coastline and initial-view regressions.
- Removed event camera targets from selection bindings, which now carry only the event ID.

- Request: prevent the initial rotation from flipping the map upside down.
- Orbit derives heading from the camera orientation instead of unstable near-vertical position offsets. Added a first-orbit regression with tiny offsets and drags in every direction; no API changes.

## 2026-11-14

- Request: scroll to zoom, drag to move the map, and Cmd/Ctrl-drag to change the angle.
- Changed browser input routing to existing camera APIs; preserved timeline scrolling.
- Request: make timeline labels pickable using their text background panes, including invisible panes.
- Shared padded pane geometry between text rendering and hit testing; cached shaped layouts on scene text and bound timeline labels to their events.
- Request: reduce HUD clutter and show selected-event text once.
- Removed the subtitle and its unused reference-date fields; hid the selected timeline label and browser status echo while retaining the detail pane and highlighted dots.
- Request: keep the selected timeline label visible with a highlighted color.
- Restored the label and matched its color to the selected event dot; retained the detail pane.

- Request: replace 3D event discs with billboard sphere impostors.
- Added world sphere primitives and ray–sphere picking, plus a dedicated billboard renderer with per-pixel lighting and surface depth. Timeline dots remain flat.

- Request: halve 3D sphere size and pick only map places/labels and events; ignore other clicks.
- Added a world-picking candidate filter, bound map-label panes to their places, and removed camera movement on empty or decorative clicks. Sphere radius is now 0.04; place markers and HUD dots retain their sizes.

- Request: shade event connections and vertical stems like the spheres.
- Added tube primitives and a cylinder-impostor renderer with matching lighting and per-pixel surface depth. Tube diameter retains the previous line width; map grid and HUD remain flat, and tubes are not pickable.
