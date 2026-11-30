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
| `app` | Own application state, configuration, input actions, and scene rebuilds. |
| `config` | Load shared layout settings and named dark/light themes from bundled JSON. |
| `config::theme` | Validate theme types, colors, and opacity; convert sRGB hex to linear RGB. |
| `events` | Parse and validate event data. |
| `geography` | Parse geographic layers, triangulate polygons, and clip fills and lines to bounds. |
| `geography::terrain` | Read elevation grids, build relief, and drape geographic layers. |
| `composer` | Infer map context and compose event strands. |
| `sculptor` | Translate compositions into scene primitives. |
| `scene` | World/HUD primitives and hit testing. |
| `camera` | Projection, orbit, focus, and zoom. |
| `text` | Shape text and rasterize glyphs. |
| `render` | Convert scenes into drawing data. |
| `render::gpu` | Manage wgpu resources and frame submission. |
| `render::sphere` | Build billboard quads and render shaded sphere surfaces with depth. |
| `render::text` | Maintain the glyph atlas and draw text. |
| `web` | Adapt browser values to the application through a thin Wasm bridge. |
| `web/app.js` | Download fonts, forward browser theme preference and input, and schedule redraws. |

The example embeds `data/einstein.json`. Scene construction and rendering are separate calls:

```text
web/app.js
├── WebApp::create(...) → app::App::create(...)
│   ├── config::load(browser preference) → layout + named theme
│   ├── events::Dataset::parse(json) → Dataset
│   ├── geography::Dataset::parse(sources) → geography
│   └── composer::build(dataset, config) → scene + selection bindings
│       ├── geography::build(geography, bounds) → clipped fills and line segments
│       └── sculptor::build(composition, config)
│           └── scene::Scene::new(config)
└── WebApp::draw() → app::App::draw()
    └── render::Renderer::draw(scene)
        ├── camera::Camera::clip_from_world(...)
        ├── scene::Transform::clip_from_local(...) → world or HUD projection
        ├── text::FontSystem::{layout, rasterize}(...)
        └── render::gpu::Gpu::draw(draw_list)
            ├── render::text::TextRenderer::{prepare, draw}(...)
            └── wgpu → canvas
```

The current experiment uses one map with a chronological polyline above it.
Its physical baseline uses bundled present-day land, lakes, and major rivers from
[Natural Earth 1:110m](https://www.naturalearthdata.com/downloads/110m-physical-vectors/),
[release v5.1.2](https://github.com/nvkelso/natural-earth-vector/tree/v5.1.2/geojson).
The data is [public domain](https://www.naturalearthdata.com/about/terms-of-use/)
and stored unchanged in `data/land.geojson`,
`data/lakes.geojson`, and `data/rivers.geojson` (upstream
`ne_110m_land`, `ne_110m_lakes`, and `ne_110m_rivers_lake_centerlines`).
Green lowlands, yellow foothills, brown highlands, gray-white peaks, and ocean-colored lakes use triangle meshes; thin
blue rivers have round joins. `earcutr` triangulates polygon interiors and holes
once at load time; geography intersects these with an elevation grid before sculptor
projects them. Land has real, compressed 3D relief with subtle northwest lighting.
Per-vertex colors blend through green, muted yellow, brown, and gray-white, with evenly spaced stops from 500–4,000 m, interpolated by the shader.
Lakes, rivers, place markers, and stem feet follow the same surface;
event heights continue to encode time independently of terrain.
Place markers are 50%-opacity discs with names close to their right. Their world-positioned
overlay layer draws above terrain/events and below the HUD, so relief cannot hide them.
Disc diameters (8 CSS pixels), label font sizes (12 CSS pixels), and gaps (2 CSS pixels)
stay constant through zoom. Places share world anchors with pixel offsets; their rotated
pixel axes retain map alignment and tilt foreshortening. Picking uses the same projection.
Rivers keep a constant 1 CSS-pixel thickness through zoom and rotation.
The renderer expands their projected endpoints into round strokes using the existing
triangle pipeline and depth testing.
Terrain is always visible, without a toggle.
Geography caches the last bounds across scene rebuilds.
The temporary world preview spans all longitudes and latitudes. It takes every sixth
elevation row and column at load time, producing a 361 × 181 grid at 1° spacing.
All terrain and draped layers use this grid; the source file is unchanged.

`data/terrain.bin` derives from GMT's
[10-arc-minute, gridline-registered Earth Relief grid](https://oceania.generic-mapping-tools.org/server/earth/earth_relief/earth_relief_10m_g.grd),
based on [SRTM15+ v2.7](https://topex.ucsd.edu/pub/srtm15_plus/README_V2.7.txt)
([Tozer et al., 2019](https://doi.org/10.1029/2019EA000658)).
GMT applies a [52.4 km Gaussian filter](https://www.generic-mapping-tools.org/remote-datasets/earth-relief.html);
this is broad geographic context, not detailed local topography or exact summit heights.
Samples below sea level are clamped to zero when building the surface.
The 2161 × 1081 grid is stored south-to-north as little-endian signed 16-bit whole
meters. Its 40-byte header contains `STRDEM01`, two `u32` dimensions, then `f64`
west longitude, south latitude, and degree spacing. To reproduce it, install Python
`netCDF4` and `numpy`, download the source grid, and run:

```sh
python3 tools/prepare-terrain.py earth_relief_10m_g.grd data/terrain.bin
```

Source SHA-256: `4b64b4dd46d26d07c8542a46edec205c08a7b248ac8ab53610407ae4ebf2af57`.

No modern political borders or background settlements are included. These layers
are a baseline, not a reconstruction of historical geography.
The initial view looks straight down, with north at the top, and temporarily fits
the whole world above the HUD timeline.
Longitude and latitude determine horizontal position; elapsed time determines
height across a shallow 0.9-unit span. Place names sit on the map; 3D events use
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

`config/config.json` holds shared map, event, text, and timeline dimensions.
Its `default_themes.dark` and `default_themes.light` values name theme files in
the same directory, without `.json`. The supplied themes are `config/dark.json`
and `config/light.json`; each declares its `kind`, palette, and opacity.
Colors use sRGB `#RRGGBB` or `#RRGGBBAA` notation.
`layout.map.terrain` sets `elevation_scale` (world units per meter) and `shading` (0–1).
`sample_step` selects every Nth row and column; it must divide both grid spans.
It is temporarily 6 for the world preview; 1 restores the source resolution.
The initial scale is 0.02 world units per kilometer; the bundled relief remains
below the earliest events. Theme `colors.land`, `colors.foothill`, `colors.highland`, and `colors.peak`
set the elevation palette.
`layout.map.river_width` sets stroke thickness in CSS pixels; theme `opacity.places`
sets disc opacity. `layout.map.marker_size` and `layout.text.label_gap` set the disc diameter
and name gap in CSS pixels; `layout.text.size × layout.text.scale` sets place-label font size.
`layout.events.radius` sets event-dot radius in CSS pixels; `layout.line_width` sets
the thickness of both connecting tubes and vertical stems in CSS pixels.
Event dots use `colors.event`; selected dots and their timeline label use
`colors.selected_event`. Text uses separate palette colors.

The browser's preferred color scheme selects the corresponding default theme.
Preference changes update the scene, canvas background, and page colors while
preserving the camera, selected event, and timeline offset.
JavaScript forwards only `dark` or `light`; Rust loads and validates configuration.
The configuration and two themes are embedded with explicit `include_str!` entries.
Edits require `make web` followed by a page reload; adding a theme also requires
an entry in `src/config/theme.rs`. Numerical safeguards and depth offsets stay in Rust.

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

Polygon features additionally expose `Feature.fill: Option<Mesh>`. Fills cover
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
The current application still uses bundled geography; this module is ready for
separate integration. Decoding/enrichment and fixture tests run natively.

The separate, pure `tile_selection` module selects camera-visible XYZ addresses
at a caller-supplied zoom without fetching or rendering:

```rust
let requested = tile_selection::select_tiles(
    camera.clip_from_world(aspect).ok_or(tile_selection::SelectError::InvalidView)?,
    &map_frame,
    &tile_selection::TileDetail { zoom: 3, max_tiles: 64 },
)?;
```

`MapFrame` describes the existing planar map: `origin` is longitude/latitude in
degrees at world zero, `units_per_degree` scales north/south distances, and
`elevation_units_per_meter` scales heights. X points east, Y up, and Z south.
Longitude distances also use the origin latitude's cosine, clamped to 0.01 to
match `sculptor`. Supply the same mapping used to build scene geometry; the
current application does not yet retain or pass this frame to the selector.
`elevation_range_m` must bound all ground heights, including negative elevations.

Selection traverses coarse tiles and rejects their height envelopes against the
camera frustum, using WebGPU's zero-to-one depth range. It handles tilted and
horizon views without requiring viewport corners to hit the ground. Coverage
is conservative: extra tiles may survive, and no occlusion testing is performed.
Output is deterministic, with no duplicates. Exceeding `max_tiles` returns
`BudgetExceeded` instead of partial coverage. Invalid matrices, map frames,
zooms, and zero budgets return errors.

The selector supports XYZ zooms 0–31; callers must restrict zoom to their source's
supported range before passing addresses to `TileSource::fetch_tile`. It selects
the canonical world only, with no repeated worlds across the dateline or coverage
outside Web Mercator's latitude limits. Automatic detail selection, asynchronous
loading coordination, and scene integration remain separate work.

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

The top-right FPS counter shows rendered frames per second, sampled every 500 ms.
It drops to 0 while idle because rendering is requested only when the view changes.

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
