# Strandscape

Strandscape is a software project for visualizations of people and ideas evolving
in time and space. It brings information from multiple sources into a shared visual
context to reveal connections, movements, and change.

## Concept

Timelines show when things happened; geographic views show where. Together, 
they help trace a person's journey, follow the spread of an idea, or explore
how different histories intersect.

Events connect these stories to dates, places, people, ideas, and supporting media.
Information from multiple sources can be explored together, with its origins preserved.

## Examples

- A biography connecting places lived, people encountered, work produced, and archival material.
- The history of an idea across publications, correspondence, people, and places.
- A trip connecting stops and experiences with photos, videos, and other records.

## Architecture

| Module | Responsibility |
| --- | --- |
| `app` | Own application state and input; coordinate event composition, map preparation, and scene rebuilds. |
| `config` | Validate the layout and theme JSON passed by the page; pick the dark or light theme. |
| `config::theme` | Validate theme types, colors, and opacity; convert sRGB hex to linear RGB. |
| `events` | Parse and validate event data. |
| `geography` | Expose each tile’s terrain and water meshes for scene construction; pack tiles as bytes and load them through the tile workers. |
| `tiles` | Fetch vector and elevation tiles and build draped meshes. |
| `composer` | Compose ordered events, distinct places, and selection emphasis independently of geography and rendering. |
| `sculptor` | Combine event compositions and prepared map data into scene primitives. |
| `scene` | World/HUD primitives and hit testing. |
| `camera` | Projection, orbit, focus, and zoom. |
| `text` | Shape text and rasterize glyphs. |
| `render` | Convert scenes into drawing data. |
| `render::gpu` | Manage wgpu resources and frame submission. |
| `render::sphere` | Build billboard quads and render shaded sphere surfaces with depth. |
| `render::text` | Maintain the glyph atlas and draw text. |
| `render::labels` | Choose the map labels to show without overlaps or repeated names. |
| `web` | Adapt browser values to the application through a thin Wasm bridge; export the worker-side `TileWorker`. |
| `web/app.js` | Download fonts and configuration, start the tile workers, forward browser theme preference and input, and schedule redraws. |
| `web/tile-worker.js` | Fetch, decode, and mesh tiles off the main thread, replying with transferred bytes. |

The example embeds `data/einstein.json`. Scene construction and rendering are separate calls:

```text
web/app.js
├── WebApp::create(...) → app::App::create(...)
│   ├── config::load(configuration JSON, browser preference) → layout + theme
│   ├── events::Dataset::parse(json) → Dataset
│   ├── composer::build(dataset, selected) → event composition
│   └── sculptor::build(composition, no tiles, config) → scene + selection bindings
│       └── scene::Scene::new(config)
├── WebApp::fetch_next_tile() → app::App::fetch_next(), one per idle worker after each draw
│   └── geography::TileLoader::load(address) → TileData
│       └── worker: TileWorker::load → geography::fetch_tile → tiles::TileSource::fetch_tile
│           └── geography::encode → transferred bytes → geography::decode
└── WebApp::draw() → app::App::draw()
    └── render::Renderer::draw(scene)
        ├── camera::Camera::clip_from_world(...)
        ├── scene::Transform::clip_from_local(...) → world or HUD projection
        ├── text::FontSystem::{layout, rasterize}(...)
        └── render::gpu::Gpu::draw(draw_list)
            ├── render::text::TextRenderer::{prepare, draw}(...)
            └── wgpu → canvas
```

`composer::Composition` owns the title, chronological strand, and distinct places.
App retains recently used tiles. Sculptor projects the tiles into the
same world frame and samples their terrain meshes at place coordinates to position
markers and stem feet. Event heights continue to encode time independently.
Places outside the drawn tiles stand at sea level. Composer has no geography,
layout, font, viewport, or scene dependency.

The current experiment uses one map with a chronological polyline above it.
Each active tile supplies terrain and water polygons. Terrain relief uses the same scale as the map, without exaggeration. Its subtle lighting, from the northwest by default, is computed from exaggerated slopes, so relief stays readable.
Per-vertex colors blend through green, muted yellow, brown, and gray-white, with evenly spaced stops from 500–4,000 m, interpolated by the shader.
Water polygons, place markers, and stem feet follow the same surface;
event heights continue to encode time independently of terrain.
Muted longitude/latitude lines cover the whole world, with or without tiles, just above the highest summit.
Place markers are 50%-opacity discs with names close to their right. Their world-positioned
overlay layer draws above terrain/events and below the HUD, so relief cannot hide them.
Disc diameters (8 CSS pixels), label font sizes (12 CSS pixels), and gaps (2 CSS pixels)
stay constant through zoom. Places share world anchors with pixel offsets; their rotated
pixel axes retain map alignment and tilt foreshortening. Picking uses the same projection.
The app retains the map across scene rebuilds.
The initial view looks straight down, with north at the top, and temporarily fits
the whole world above the HUD timeline.
Longitude and latitude determine horizontal position; elapsed time determines
height across a shallow 0.9-unit span. Event heights above the ground shrink in proportion
to the camera distance, so events stay in view at every zoom. Place names sit on the map; 3D events use
shaded sphere impostors with surface depth and matching projected-circle picking, without labels.
Event dots stay 8 CSS pixels across (12 when selected); connecting tubes and vertical stems
stay 2 CSS pixels thick, including segments whose ends have different depths.
The renderer expands projected anchors and centerlines in pixels; shaders reconstruct
rounded surfaces for lighting and depth testing. Tube opacity and world positions are preserved.
Only events, place markers, and place labels respond to 3D clicks; other clicks
leave the view unchanged.
A bottom HUD timeline uses flat dots for every event, with time-proportional gaps
clamped to a 24 CSS-pixel minimum. Its 12-pixel labels rise at 45°, showing the date
and a shortened description. Scroll over its bottom strip to move an overflowing
timeline and its labels horizontally;
the rest of the HUD stays fixed. Selecting an event enlarges and highlights its HUD
and 3D dots and its timeline label, and shows its date and description in an opaque
HUD pane. Event selection preserves the camera; clicking a map place still recenters it.
The dataset title stays on the HUD. The 3D line connects successive located events,
skipping unknown locations.
All events, including Princeton, remain available.
Historical geography is deferred.

## Configuration

`web/config/config.json` holds shared map, event, text, and timeline dimensions.
Its `default_themes.dark` and `default_themes.light` values name theme files in
the same directory, without `.json`. The supplied themes are `dark.json`,
`light.json`, and `light-flat.json` (one land color at all heights); each declares its `kind`, palette, and opacity.
Colors use sRGB `#RRGGBB` or `#RRGGBBAA` notation.
`layout.map.terrain` sets how land is lit: `slope_exaggeration` lights slopes as if that many times steeper
(1 is real), with `min_zoom` for the coarsest tiles (zoom 1), `max_zoom` for the finest (zoom 10), and linear steps between them. `light` points toward the light as `[east, north, up]`. Land brightness is `ambient + (1 − ambient) × max(0, normal · light)`:
`ambient` (0–1) in full shadow, up to 1 facing the light. Lower values deepen shadows and slightly darken flat land. Theme `colors.land`, `colors.foothill`, `colors.highland`, and `colors.peak`
set the elevation palette.
Theme `colors.water_label` colors sea and lake names. Theme `opacity.labels` sets the opacity of names other than event places, and of the small discs marking named cities.
`layout.map.grid` sets the longitude/latitude lines: `step_degrees` is their spacing, a divisor of 90 (smaller is denser),
and `opacity` (0–1) their strength; 0 hides them.
Theme `opacity.places` sets disc opacity. `layout.map.marker_size` and `layout.text.label_gap` set the disc diameter
and name gap in CSS pixels; `layout.text.size × layout.text.scale` sets place-label font size.
`layout.events.radius` sets event-dot radius in CSS pixels; `layout.line_width` sets
the thickness of both connecting tubes and vertical stems in CSS pixels.
Event dots use `colors.event`; selected dots and their timeline label use
`colors.selected_event`. Text uses separate palette colors.

The browser's preferred color scheme selects the corresponding default theme.
Preference changes update the scene, canvas background, and page colors while
preserving the camera, selected event, and timeline offset.
`web/app.js` downloads `config.json` and the two themes it names; Rust validates them all at startup.
Adding or editing a file needs only a page reload. Tests use the fixed `src/config/fixture.json`,
plus one that validates every file in `web/config/`. Numerical safeguards and depth offsets stay in Rust.

## Development

### Tiled geography module

The independent `tiles` module fetches OpenFreeMap vector tiles and adds ground
heights from Mapzen Terrarium elevation tiles. Its crate-internal browser API is:

```rust
let mut source = tiles::TileSource::new(tiles::Config::default())?;
let data = source.fetch_tile(tiles::TileInfo { zoom: 14, x: 8802, y: 5373 }).await?;
```

`TileInfo` uses XYZ/Web Mercator addressing. OpenFreeMap currently provides zooms
0–14; unsupported zooms and invalid coordinates return errors. `TileData.layers`
preserves all supplied layer names. Features retain optional `class`/`subclass`
and point, line, or polygon geometry with `[longitude_degrees, latitude_degrees,
elevation_meters]` vertices; each polygon contains its exterior ring, then holes.
IDs and other attributes are discarded. No building extrusion is produced.

`TileData.terrain.mesh` covers the complete tile, including tiles without vector
features. `Mesh.vertices` holds longitude/latitude/elevation triples and
`Mesh.indices` holds counterclockwise vertex-index triples. Terrain vertices retain
the 256 × 256 pixel-centered elevation samples; a neighboring sample halo supplies
border faces, which are clipped to the tile bounds. Heights remain in meters,
including negative values. A full-resolution tile contains roughly 133,000 faces.
`Terrain.slopes` holds the rise at each mesh vertex in meters per degree east and north.
`sculptor` lights each vertex by its slope, and the GPU blends the colors across faces
(Gouraud shading). Same-zoom neighbors have matching slopes along their shared edge.

Polygon features additionally expose `Feature.fill: Option<Rc<Mesh>>`. Fills cover
polygon interiors, preserve holes and disconnected pieces, and are clipped to the
owning tile. Each fill triangle lies on a terrain face. Buffered polygon rings
remain available in `Feature.geometry`; points and lines have no fill mesh.
Lines and rings split at global pixel-cell edges, tile seams, and terrain diagonals
so their segments follow the same surface.

Use `data.terrain.height([longitude, latitude])` for marker and stem-foot heights.
It locates a returned terrain triangle and interpolates barycentrically in the
longitude/latitude plane used by the renderer. It returns `None` outside the tile
or for non-finite coordinates; tile boundaries are included. Raster bilinear
sampling is not used for these lookups.

Equal-zoom neighbors independently generate matching seam vertices and heights
when their source outlines match. Clipping uses a shared binary coordinate grid
of 2^-40 degrees (about 0.1 micrometers at the equator), retaining collinear boundary
vertices through triangulation. Mixed-zoom stitching and source-boundary repair
are not included. Longitude wraps for elevation lookup; buffered output longitudes
remain continuous across dateline crossings. The canonical dateline edges differ
by 360° in longitude. Sampling beyond Web Mercator latitude coverage returns an error.

`Config` sets the vector TileJSON URL, elevation URL template, and cache capacities
(defaults: 8 completed tiles and 32 decoded elevation grids). Successful requests
return `Rc<TileData>` so cache hits share geometry. Caches retain recently used
entries and evict the least recent; returned data remains valid after eviction.
HTTP uses the browser cache as well. Fetch/decode failures are not cached, and a
request retains all required grids while building, even with a smaller cache.
The app fetches all four zoom-one tiles at startup and keeps them. They meet at Greenwich
and the equator and extend to about 85° north and south, and they supply ground heights
for places outside the drawn tiles. `Config.layers` limits which vector layers are meshed;
the app keeps `water`, `waterway`, `place`, and `water_name`. Rivers come as lines from zoom 4; `Terrain::stroke`
turns them into ribbons of water, at most 2 CSS pixels wide.
Each tile also names up to 25 cities, towns, seas, and lakes in English, with modern names.
Accents the font lacks are dropped (Łódź → Łódz). On each draw, `render::labels` shows the
most important names that fit: the selected place, event places by number of events, then
the map's own ranking. Hidden event places keep their dots.

On each draw, the app asks `tile_selection` for the tiles that would show the view at full
detail: zooms 1–10, split when wider than 768 CSS pixels, 20 tiles at most. `TileStore::plan`
covers them with ready tiles. Where one is missing, it keeps ready tiles up to three levels
finer and fills the remaining gaps with pieces cut from the nearest ready coarser tile
(`sculptor::Gap`, `scene::Mesh::crop`). Areas without any stay empty, as at startup. Tiles therefore never overlap, and a missing tile
never blurs its neighbors. After a jump of several levels, tiles two levels coarser load
first as a preview. Three workers load tiles, nearest first, and each draw stages at most one tile's meshes and GPU buffers. Beyond 36 loaded
tiles, the least recently used are freed with their meshes and buffers. Changing theme
invalidates the colored meshes and their buffers.

The separate, pure `tile_selection` module selects camera-visible XYZ addresses
without fetching or rendering:

```rust
let wanted = tile_selection::select_tiles(
    camera.clip_from_world(aspect).ok_or(tile_selection::SelectError::InvalidView)?,
    &map_frame,
    &tile_selection::TileDetail {
        min_zoom: 1,
        max_zoom: 10,
        eye: camera.eye(),
        split_ratio: 768.0 / f64::from(camera.focal_length(viewport_height)),
        max_tiles: 20,
    },
)?;
```

`MapFrame` describes the existing planar map: `origin` is longitude/latitude in
degrees at world zero, `units_per_degree` scales north/south distances, and
`elevation_units_per_meter` scales heights. X points east, Y up, and Z south.
Longitude distances also use the origin latitude's cosine, clamped to 0.01 to
match `sculptor`. Supply the same mapping used to build scene geometry.
`elevation_range_m` must bound all ground heights, including negative elevations;
the app uses Earth's full range, since tiles are selected before their heights are known.
The app logs its active tile IDs, and the source of each gap piece, to the browser debug console when they change.

Selection starts from the world tile and rejects height envelopes outside the
camera frustum, using WebGPU's zero-to-one depth range. It repeatedly splits the tile
that looks largest until every tile is narrower than `split_ratio` times its distance
from `eye`. Nearby tiles are therefore finer than distant ones. It handles tilted and
horizon views without requiring viewport corners to hit the ground. Coverage
is conservative: extra tiles may survive, and no occlusion testing is performed.
Output is deterministic, nearest first, without overlaps. Reaching `max_tiles` leaves
tiles coarser; it returns `BudgetExceeded` only if `min_zoom` cannot be covered.
Invalid matrices, map frames, zooms, and zero budgets return errors.

The selector supports XYZ zooms 0–31; callers must restrict zoom to their source's
supported range before passing addresses to `TileSource::fetch_tile`. It selects
the canonical world only, with no repeated worlds across the dateline or coverage
outside Web Mercator's latitude limits.

Sources: [OpenFreeMap](https://openfreemap.org/), using the
[OpenMapTiles schema](https://openmaptiles.org/schema/) and
[OpenStreetMap data](https://www.openstreetmap.org/copyright);
[Mapzen Terrain Tiles](https://registry.opendata.aws/terrain-tiles/), with
[source attribution](https://github.com/tilezen/joerd/blob/master/docs/attribution.md).
Consumers displaying these layers must provide the source attribution.

An optional network smoke test fetches one Berlin tile and its elevation grids:

```sh
cargo test tiles::tests::fetches_live_tile -- --ignored --nocapture
```

### Running the application

The `DEBUG` constant in `web/app.js` shows or hides the top-right debug overlay
and blue outlines with XYZ IDs for all active tiles; reload after changing it. Outlines are flat, just above the
highest terrain; theme `colors.debug` sets their color, and `opacity.tile_outlines` and `opacity.tile_ids` their opacity. The polygon count covers every
triangle submitted by the last draw, except text glyphs. The renderer skips meshes
whose bounding boxes lie outside the view; partly visible tiles are drawn whole.

The overlay also shows frames per second and mean CPU time inside `app.draw()`.
A frame lasts from its animation-frame timestamp to the next one, whether or not
that one draws, so pauses between draws are not counted. The numbers update after
every 500 ms of accumulated frame time.

`make serve` makes browsers revalidate each file, so a normal reload loads the latest build.

Install the browser build tools:

```sh
make install-tools
```

Build and serve:

```sh
make web
make serve
```

Open http://localhost:8080.

Check the crate with `make check`.
