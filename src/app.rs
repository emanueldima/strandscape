use {
    crate::{
        composer, config,
        events::{self, Dataset},
        geography,
        render::{RenderError, Renderer},
        sculptor::{self, Target as Subject},
        text::{FontError, FontId},
        tile_selection::{self, SelectError, TileDetail},
        tiles::TileInfo,
    },
    glam::{Vec2, Vec3},
    std::{cell::RefCell, collections::BTreeMap, rc::Rc},
    thiserror::Error,
};

#[cfg(target_arch = "wasm32")]
pub(crate) use crate::render::Target;
#[cfg(target_arch = "wasm32")]
use crate::{
    render::RenderConfig,
    text::{FontConfig, FontSystem},
};
pub(crate) use crate::{render::Viewport, sculptor::Debug};
#[cfg(target_arch = "wasm32")]
use futures_util::future::try_join_all;

pub(crate) struct App {
    settings: config::Config,
    dataset: Dataset,
    geography: Vec<geography::TileData>,
    gaps: Vec<sculptor::Gap>,
    // Always loaded, for coarse coverage and off-screen ground heights.
    world: Vec<geography::TileData>,
    tiles: Rc<RefCell<TileStore>>,
    mesh_cache: sculptor::MeshCache,
    // Tiles the last draw was missing, most urgent first.
    needed: Vec<TileInfo>,
    output: sculptor::Output,
    renderer: Renderer,
    viewport: Vec2,
    selected: Option<String>,
    debug: Debug,
    triangles: usize,
}

struct TileStore {
    loaded: BTreeMap<TileInfo, LoadedTile>,
    // Counts draws, to find the least recently used tiles.
    frame: u64,
    #[cfg(target_arch = "wasm32")]
    idle_loaders: Vec<geography::TileLoader>,
    loading: Vec<TileInfo>,
    failed: Vec<TileInfo>,
}

struct LoadedTile {
    data: geography::TileData,
    used: u64,
}

#[derive(Debug, Error)]
pub(crate) enum AppError {
    #[error(transparent)]
    Selection(#[from] SelectError),
    #[error(transparent)]
    Config(#[from] config::ConfigError),
    #[error(transparent)]
    Events(#[from] events::DataError),
    #[cfg(target_arch = "wasm32")]
    #[error(transparent)]
    Geography(#[from] geography::TileError),
    #[error(transparent)]
    Font(#[from] FontError),
    #[error(transparent)]
    Compose(#[from] composer::ComposeError),
    #[error(transparent)]
    Render(#[from] RenderError),
    #[error(transparent)]
    Scene(#[from] sculptor::BuildError),
}

impl App {
    #[cfg(target_arch = "wasm32")]
    pub(crate) async fn create(
        target: Target,
        workers: Vec<web_sys::Worker>,
        font_bytes: Vec<u8>,
        viewport: Viewport,
        preference: &str,
    ) -> Result<(App, String), AppError> {
        let settings = config::load(preference.parse().map_err(config::ConfigError::from)?)?;
        let page_css = settings.theme.page_css();
        let clear_color = settings.theme.colors.background.linear.map(f64::from);
        let fonts = FontSystem::new(FontConfig {
            fonts: vec![(FONT, font_bytes)],
        })?;

        let dataset = Dataset::parse(include_bytes!("../data/einstein.json"))?;
        let composition = composer::build(&dataset, None)?;
        let mut loaders: Vec<_> = workers
            .into_iter()
            .map(geography::TileLoader::new)
            .collect();
        let mut world = Vec::new();
        for y in 0..1 << WORLD_ZOOM {
            for x in 0..1 << WORLD_ZOOM {
                world.push(TileInfo {
                    zoom: WORLD_ZOOM,
                    x,
                    y,
                });
            }
        }
        // Each loader takes one tile at a time.
        let mut geography = Vec::new();
        for ids in world.chunks(loaders.len()) {
            let loads = loaders.iter_mut().zip(ids).map(|(l, id)| l.load(*id));
            geography.extend(try_join_all(loads).await?);
        }
        let size = (Vec2::new(viewport.width as f32, viewport.height as f32)
            / viewport.scale_factor as f32)
            .max(Vec2::ONE);
        let mut mesh_cache = sculptor::MeshCache::new();
        let output = build_scene(
            &mut mesh_cache,
            &composition,
            &SceneConfig {
                settings: &settings,
                geography: &geography,
                font: FONT,
                viewport: size,
                timeline_offset: 0.0,
                debug: Debug::Shown,
                gaps: &[],
                fallback: &[],
            },
        )?;
        let renderer = Renderer::new(
            target,
            fonts,
            RenderConfig {
                viewport,
                clear_color,
            },
        )
        .await?;
        Ok((
            Self {
                settings,
                dataset,
                tiles: Rc::new(RefCell::new(TileStore {
                    loaded: geography
                        .iter()
                        .cloned()
                        .map(|data| (data.id, LoadedTile { data, used: 0 }))
                        .collect(),
                    frame: 0,
                    idle_loaders: loaders,
                    loading: Vec::new(),
                    failed: Vec::new(),
                })),
                world: geography.clone(),
                geography,
                gaps: Vec::new(),
                mesh_cache,
                needed: Vec::new(),
                output,
                renderer,
                viewport: size,
                selected: None,
                debug: Debug::Shown,
                triangles: 0,
            },
            page_css,
        ))
    }

    pub(crate) fn set_theme(&mut self, preference: &str) -> Result<String, AppError> {
        self.settings = config::load(preference.parse().map_err(config::ConfigError::from)?)?;
        // The next draw cuts the gaps again in the new colors.
        self.gaps.clear();
        self.mesh_cache.clear();
        self.renderer.clear_meshes();
        self.rebuild(self.output.timeline.offset)?;
        self.renderer
            .set_background(self.settings.theme.colors.background.linear.map(f64::from));
        Ok(self.settings.theme.page_css())
    }

    pub(crate) fn set_debug(&mut self, debug: Debug) -> Result<(), AppError> {
        if self.debug == debug {
            return Ok(());
        }
        self.debug = debug;
        self.rebuild(self.output.timeline.offset)
    }

    // Triangles submitted by the last draw, excluding text glyphs.
    pub(crate) fn triangles(&self) -> usize {
        self.triangles
    }

    pub(crate) fn draw(&mut self) -> Result<bool, AppError> {
        let wanted = self.select_tiles()?;
        // World tiles stay loaded; sculptor builds their meshes on demand.
        let finer = self.mesh_cache.keys().filter(|id| id.zoom > WORLD_ZOOM);
        let ready: Vec<_> = self
            .world
            .iter()
            .map(|tile| tile.id)
            .chain(finer.copied())
            .collect();
        let Plan {
            active,
            gaps,
            needed,
        } = self.tiles.borrow().plan(&wanted, &ready);
        let drawn = self.geography.iter().map(|tile| tile.id);
        let drawn_gaps = self.gaps.iter().map(|gap| (gap.area, gap.source.id));
        let changed = !drawn.eq(active.iter().copied()) || !drawn_gaps.eq(gaps.iter().copied());
        if changed {
            let geography = active
                .iter()
                .map(|id| self.tiles.borrow().loaded[id].data.clone())
                .collect();
            let previous = std::mem::replace(&mut self.geography, geography);
            // Reuse the pieces that are still needed.
            let mut previous_gaps = std::mem::take(&mut self.gaps);
            for &(area, source) in &gaps {
                let same = |gap: &sculptor::Gap| gap.area == area && gap.source.id == source;
                self.gaps.push(match previous_gaps.iter().position(same) {
                    Some(index) => previous_gaps.swap_remove(index),
                    None => sculptor::Gap::build(
                        &mut self.mesh_cache,
                        area,
                        &self.tiles.borrow().loaded[&source].data,
                        &self.settings,
                    ),
                });
            }
            if let Err(error) = self.rebuild(self.output.timeline.offset) {
                // The next draw cuts the gaps again.
                self.geography = previous;
                self.gaps.clear();
                return Err(error);
            }
        }
        self.triangles = self.renderer.draw(&mut self.output.scene)?;

        // Free tiles unused for longest, with their meshes and GPU buffers.
        let sources = gaps.iter().map(|(_, source)| source);
        let keep: Vec<_> = active
            .iter()
            .chain(sources)
            .chain(&needed)
            .copied()
            .collect();
        let evicted = self.tiles.borrow_mut().evict(&keep);
        for id in &evicted {
            self.mesh_cache.remove(id);
        }
        if changed || !evicted.is_empty() {
            self.renderer.retain_meshes();
        }

        let tiles = self.tiles.borrow();
        self.needed = needed;
        // Stage at most one loaded tile per frame while the current ones remain interactive.
        let Some((id, tile)) = self
            .needed
            .iter()
            .filter(|id| !self.mesh_cache.contains_key(id))
            .find_map(|id| tiles.loaded.get_key_value(id))
        else {
            return Ok(false);
        };
        let meshes = sculptor::TileMeshes::build(&tile.data, &self.settings);
        self.renderer.prepare_meshes(&meshes.meshes);
        self.mesh_cache.insert(*id, meshes);
        Ok(true)
    }

    // Name the drawn tiles and gaps, e.g. "9/266/180" and "9/267/180 from 1/1/0".
    pub(crate) fn active_tiles(&self) -> Vec<String> {
        let name = |id: TileInfo| format!("{}/{}/{}", id.zoom, id.x, id.y);
        let tiles = self.geography.iter().map(|tile| name(tile.id));
        let gaps = self
            .gaps
            .iter()
            .map(|gap| format!("{} from {}", name(gap.area), name(gap.source.id)));
        tiles.chain(gaps).collect()
    }

    // Start loading the most urgent tile, or return None without one or without an idle loader.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn fetch_next(
        &mut self,
    ) -> Option<impl Future<Output = Result<(), geography::TileError>> + 'static> {
        let tiles = Rc::clone(&self.tiles);
        let mut store = tiles.borrow_mut();
        let id = store.next(&self.needed)?;
        let mut loader = store.idle_loaders.pop()?;
        store.loading.push(id);
        drop(store);
        // Own the loader across the await so camera events can keep borrowing App.
        Some(async move {
            let result = loader.load(id).await;
            let mut store = tiles.borrow_mut();
            store.idle_loaders.push(loader);
            store.loading.retain(|other| *other != id);
            match result {
                Ok(data) => {
                    let used = store.frame;
                    store.loaded.insert(id, LoadedTile { data, used });
                    Ok(())
                }
                Err(error) => {
                    store.failed.push(id);
                    Err(error)
                }
            }
        })
    }

    pub(crate) fn retry_tiles(&mut self) {
        self.tiles.borrow_mut().failed.clear();
    }

    // Choose the tiles that would show this view at full detail.
    fn select_tiles(&self) -> Result<Vec<TileInfo>, SelectError> {
        let Some(frame) = &self.output.map_frame else {
            return Ok(Vec::new());
        };
        let camera = &self.output.scene.camera;
        let clip = camera
            .clip_from_world(self.viewport.x / self.viewport.y)
            .ok_or(SelectError::InvalidView)?;
        tile_selection::select_tiles(
            clip,
            frame,
            &TileDetail {
                min_zoom: WORLD_ZOOM,
                max_zoom: MAX_ZOOM,
                eye: camera.eye(),
                split_ratio: f64::from(MAX_TILE_PX / camera.focal_length(self.viewport.y)),
                max_tiles: MAX_VISIBLE_TILES,
            },
        )
    }

    pub(crate) fn resize(&mut self, viewport: Viewport) -> Result<(), AppError> {
        self.viewport = (Vec2::new(viewport.width as f32, viewport.height as f32)
            / viewport.scale_factor as f32)
            .max(Vec2::ONE);
        self.renderer.resize(viewport);
        self.rebuild(self.output.timeline.offset)
    }

    pub(crate) fn orbit(&mut self, x: f32, y: f32) {
        self.output.scene.camera.orbit(Vec2::new(x, y));
    }

    pub(crate) fn pan(&mut self, x: f32, y: f32) {
        self.output.scene.camera.pan(Vec2::new(x, y));
    }

    pub(crate) fn focus(&mut self, x: f32, y: f32) -> Result<Option<String>, AppError> {
        let Some(hit) = self
            .output
            .scene
            .pick(Vec2::new(x, y), self.viewport, |index| {
                self.output.bindings.contains_key(&index)
            })
        else {
            return Ok(None);
        };
        match self.output.bindings.get(&hit.item) {
            Some(Subject::Entry(id)) => {
                // Event selection updates emphasis while preserving the user's map view.
                let title = self
                    .dataset
                    .events
                    .iter()
                    .find(|event| &event.id == id)
                    .map(|event| event.title.clone());
                self.selected = Some(id.clone());
                self.rebuild(self.output.timeline.offset)?;
                Ok(title)
            }
            Some(Subject::Place(id, point)) => {
                self.output.scene.camera.focus(*point);
                Ok(self
                    .dataset
                    .events
                    .iter()
                    .filter_map(|event| event.place.as_ref())
                    .find(|place| &place.id == id)
                    .map(|place| place.name.clone()))
            }
            None => Ok(None),
        }
    }

    pub(crate) fn zoom(&mut self, scroll: f32, x: f32, y: f32) {
        self.output
            .scene
            .zoom_at(Vec2::new(x, y), self.viewport, scroll);
    }

    pub(crate) fn scroll_timeline(&mut self, x: f32, y: f32, delta: f32) -> Result<bool, AppError> {
        if !Vec3::new(x, y, delta).is_finite()
            || !(-1.0..=1.0).contains(&x)
            || !(-1.0..=1.0).contains(&y)
            || (1.0 - y) * self.viewport.y * 0.5 < self.output.timeline.top
        {
            return Ok(false);
        }
        let offset =
            (self.output.timeline.offset + delta).clamp(0.0, self.output.timeline.max_offset);
        if offset != self.output.timeline.offset {
            self.rebuild(offset)?;
        }
        Ok(true)
    }
}

impl App {
    fn rebuild(&mut self, timeline_offset: f32) -> Result<(), AppError> {
        let output = build_scene(
            &mut self.mesh_cache,
            &composer::build(&self.dataset, self.selected.as_deref())?,
            &SceneConfig {
                settings: &self.settings,
                geography: &self.geography,
                gaps: &self.gaps,
                font: FONT,
                viewport: self.viewport,
                timeline_offset,
                debug: self.debug,
                fallback: &self.world,
            },
        )?;
        // Resize, selection, and timeline scrolling preserve the user's camera.
        self.output.scene.items = output.scene.items;
        self.output.map_frame = output.map_frame;
        self.output.bindings = output.bindings;
        self.output.timeline = output.timeline;
        Ok(())
    }
}

impl TileStore {
    // Cover the wanted tiles with ready ones, which include all world tiles.
    fn plan(&self, wanted: &[TileInfo], ready: &[TileInfo]) -> Plan {
        // Ignore ready tiles elsewhere, and ones too fine to fill a wanted tile cheaply.
        let useful: Vec<_> = ready
            .iter()
            .copied()
            .filter(|id| {
                wanted.iter().any(|other| {
                    other.within(*id) || (id.within(*other) && id.zoom <= other.zoom + FINER_LEVELS)
                })
            })
            .collect();
        let mut pieces = Vec::new();
        for y in 0..1 << WORLD_ZOOM {
            for x in 0..1 << WORLD_ZOOM {
                let root = TileInfo {
                    zoom: WORLD_ZOOM,
                    x,
                    y,
                };
                pieces.extend(cover(root, wanted, &useful, root));
            }
        }
        let (active, gaps): (Vec<_>, Vec<_>) = pieces
            .into_iter()
            .partition(|(area, source)| area == source);
        let active = active.into_iter().map(|(area, _)| area).collect();

        // After a long jump, load a few coarse tiles first as a quick preview.
        let mut needed = Vec::new();
        for id in wanted {
            let zoom = id.zoom.saturating_sub(PREVIEW_LEVELS).max(WORLD_ZOOM);
            let preview = id.ancestor(zoom);
            if !needed.contains(&preview)
                && !(zoom..=id.zoom).any(|z| ready.contains(&id.ancestor(z)))
            {
                needed.push(preview);
            }
        }
        for id in wanted {
            if !needed.contains(id) {
                needed.push(*id);
            }
        }
        Plan {
            active,
            gaps,
            needed,
        }
    }

    // Find the most urgent tile not requested yet.
    fn next(&self, needed: &[TileInfo]) -> Option<TileInfo> {
        needed.iter().copied().find(|id| {
            !self.loaded.contains_key(id) && !self.loading.contains(id) && !self.failed.contains(id)
        })
    }

    // Drop the least recently used tiles over the limit, sparing `keep` and the world tiles.
    fn evict(&mut self, keep: &[TileInfo]) -> Vec<TileInfo> {
        self.frame += 1;
        for id in keep {
            if let Some(tile) = self.loaded.get_mut(id) {
                tile.used = self.frame;
            }
        }
        let mut unused: Vec<_> = self
            .loaded
            .iter()
            .filter(|(id, tile)| id.zoom > WORLD_ZOOM && tile.used < self.frame)
            .map(|(id, tile)| (tile.used, *id))
            .collect();
        unused.sort();
        unused.truncate(self.loaded.len().saturating_sub(MAX_LOADED_TILES));
        for (_, id) in &unused {
            self.loaded.remove(id);
        }
        unused.into_iter().map(|(_, id)| id).collect()
    }
}

struct Plan {
    // Ready, non-overlapping tiles to draw now.
    active: Vec<TileInfo>,
    // Areas between them, each with the ready coarser tile to cut a piece from.
    gaps: Vec<(TileInfo, TileInfo)>,
    // Tiles to load and prepare, most urgent first.
    needed: Vec<TileInfo>,
}

// Cover the wanted parts of `tile` with (area, source) pieces, where `coarser` fills gaps.
// Example: with 2/2/1 and 3/4/2 ready but not 3/5/2, draw 3/4/2 and cut 3/5/2 from 2/2/1.
fn cover(
    tile: TileInfo,
    wanted: &[TileInfo],
    ready: &[TileInfo],
    coarser: TileInfo,
) -> Vec<(TileInfo, TileInfo)> {
    let complete = wanted.iter().any(|id| tile.within(*id));
    if !complete && !wanted.iter().any(|id| id.within(tile)) {
        return Vec::new();
    }
    let source = if ready.contains(&tile) { tile } else { coarser };
    // Stop at a sharp enough tile, or when nothing finer can replace any part of this one.
    if complete && source == tile || !ready.iter().any(|id| *id != tile && id.within(tile)) {
        return vec![(tile, source)];
    }
    tile.children()
        .into_iter()
        .flat_map(|child| cover(child, wanted, ready, source))
        .collect()
}

const WORLD_ZOOM: u8 = 1;
// Place coordinates are accurate to about 1 km; finer tiles would add nothing.
const MAX_ZOOM: u8 = 10;
const PREVIEW_LEVELS: u8 = 2;
// Draw ready tiles in place of a missing one up to this many levels coarser.
const FINER_LEVELS: u8 = 3;
// Split tiles wider than this on screen, in CSS pixels.
const MAX_TILE_PX: f32 = 768.0;
const MAX_VISIBLE_TILES: usize = 20;
// Each tile takes 12–19 MB of GPU memory and slightly more in Wasm.
const MAX_LOADED_TILES: usize = 36;
const FONT: FontId = FontId(0);

struct SceneConfig<'a> {
    settings: &'a config::Config,
    geography: &'a [geography::TileData],
    gaps: &'a [sculptor::Gap],
    font: FontId,
    viewport: Vec2,
    timeline_offset: f32,
    debug: Debug,
    fallback: &'a [geography::TileData],
}

// Assemble independent inputs here so composer only handles event semantics.
fn build_scene(
    cache: &mut sculptor::MeshCache,
    composition: &composer::Composition,
    config: &SceneConfig<'_>,
) -> Result<sculptor::Output, AppError> {
    Ok(sculptor::build(
        cache,
        composition,
        (!composition.places.is_empty()).then_some(config.geography),
        &sculptor::Config {
            settings: config.settings,
            font: config.font,
            viewport: config.viewport,
            timeline_offset: config.timeline_offset,
            debug: config.debug,
            gaps: config.gaps,
            fallback: config.fallback,
        },
    )?)
}

#[cfg(test)]
mod tests {
    use {
        super::*,
        crate::{
            scene::{Item, Space},
            sculptor::Target,
        },
    };

    #[test]
    fn fills_gaps_around_ready_tiles() {
        let store = store();
        let tile = |zoom, x, y| TileInfo { zoom, x, y };
        let root = tile(1, 1, 0);

        // With nothing ready, the world tile covers its wanted descendants.
        let wanted = [tile(3, 4, 2), tile(3, 5, 2), tile(3, 6, 2)];
        let plan = store.plan(&wanted, &[root]);
        assert_eq!(plan.active, [root]);
        assert!(plan.gaps.is_empty());
        assert_eq!(plan.needed, wanted);

        // Ready tiles stay while a piece of the world tile stands in for the missing one.
        let plan = store.plan(&wanted, &[root, wanted[0], wanted[1]]);
        assert_eq!(plan.active, wanted[..2]);
        assert_eq!(plan.gaps, [(tile(2, 3, 1), root)]);
        // A closer ready tile is a better stand-in, whole or cut.
        let parents = [tile(2, 2, 1), tile(2, 3, 1)];
        let plan = store.plan(&wanted, &[root, wanted[0], parents[0], parents[1]]);
        assert_eq!(plan.active, [wanted[0], parents[1]]);
        assert_eq!(plan.gaps, [(wanted[1], parents[0])]);

        let plan = store.plan(&wanted, &[&[root], &wanted[..]].concat());
        assert_eq!(plan.active, wanted);
        assert!(plan.gaps.is_empty());

        // Nothing is drawn outside the view.
        let plan = store.plan(&[], &[root]);
        assert!(plan.active.is_empty() && plan.gaps.is_empty());
    }

    #[test]
    fn keeps_tiles_when_zooming_out() {
        let store = store();
        let tile = |zoom, x, y| TileInfo { zoom, x, y };
        let root = tile(1, 1, 0);

        // A missing tile reuses its ready child; the world tile fills the other quarters.
        let wanted = [tile(8, 133, 90)];
        let [child, others @ ..] = wanted[0].children();
        let plan = store.plan(&wanted, &[root, child]);
        assert_eq!(plan.active, [child]);
        assert_eq!(plan.gaps, others.map(|id| (id, root)));
        assert_eq!(plan.needed, [tile(6, 33, 22), wanted[0]]);

        // Once ready, the wanted tile replaces finer ones.
        let plan = store.plan(&wanted, &[root, child, wanted[0]]);
        assert_eq!(plan.active, wanted);
        assert!(plan.gaps.is_empty());

        // Far finer tiles would split the area into too many pieces.
        let speck = tile(wanted[0].zoom + FINER_LEVELS + 1, 133 << 4, 90 << 4);
        let plan = store.plan(&wanted, &[root, speck]);
        assert_eq!(plan.active, [root]);
    }

    #[test]
    fn previews_long_jumps() {
        let store = store();
        let tile = |zoom, x, y| TileInfo { zoom, x, y };
        let root = tile(1, 1, 0);
        let wanted = [tile(8, 133, 90), tile(8, 134, 90)];
        let preview = tile(6, 33, 22);
        let plan = store.plan(&wanted, &[root]);
        assert_eq!(plan.needed, [preview, wanted[0], wanted[1]]);

        // A ready preview is drawn and no longer requested.
        let plan = store.plan(&wanted, &[root, preview]);
        assert_eq!(plan.active, [preview]);
        assert!(plan.gaps.is_empty());
        assert_eq!(plan.needed, wanted);
    }

    #[test]
    fn requests_each_tile_once() {
        let mut store = store();
        let needed = [0, 1, 2, 3].map(|x| TileInfo { zoom: 9, x, y: 0 });
        assert_eq!(store.next(&needed), Some(needed[0]));

        // Skip tiles that other loaders are fetching, then loaded and failed ones.
        store.loading.push(needed[0]);
        assert_eq!(store.next(&needed), Some(needed[1]));
        let data = geography::fixture(&[], &[]);
        store.loaded.insert(needed[1], LoadedTile { data, used: 0 });
        store.failed.push(needed[2]);
        assert_eq!(store.next(&needed), Some(needed[3]));
        store.loading.push(needed[3]);
        assert_eq!(store.next(&needed), None);
    }

    #[test]
    fn evicts_least_recently_used() {
        let mut store = store();
        let tile = |x| TileInfo { zoom: 9, x, y: 0 };
        let world = TileInfo {
            zoom: WORLD_ZOOM,
            x: 0,
            y: 0,
        };
        let ids: Vec<_> = (0..MAX_LOADED_TILES as u32).map(tile).collect();
        for id in ids.iter().chain([&world]) {
            let mut data = geography::fixture(&[], &[]);
            data.id = *id;
            store.loaded.insert(*id, LoadedTile { data, used: 0 });
        }

        // One tile over the limit: the only one left out goes, and the world tile stays.
        assert_eq!(store.evict(&ids[1..]), [ids[0]]);
        assert!(store.loaded.contains_key(&world));
        assert!(store.evict(&ids[2..]).is_empty());

        // Tiles in use are kept even over the limit.
        let id = tile(1000);
        let mut data = geography::fixture(&[], &[]);
        data.id = id;
        let used = store.frame;
        store.loaded.insert(id, LoadedTile { data, used });
        let mut keep = ids[1..].to_vec();
        keep.push(id);
        assert!(store.evict(&keep).is_empty());
        assert_eq!(store.evict(&keep[1..]), [ids[1]]);
    }

    #[test]
    fn revisiting_reuses_meshes() {
        let settings = config::load(config::Kind::Light).unwrap();
        let data = Dataset::parse(include_bytes!("../data/einstein.json")).unwrap();
        let composition = composer::build(&data, None).unwrap();
        let base = geography();
        let mut detail = base.clone();
        detail[0].id.zoom += 1;
        let mut cache = sculptor::MeshCache::new();
        let mut render = |tiles: &[geography::TileData]| {
            let output = build_scene(
                &mut cache,
                &composition,
                &SceneConfig {
                    settings: &settings,
                    geography: tiles,
                    font: FONT,
                    viewport: Vec2::new(800.0, 600.0),
                    timeline_offset: 0.0,
                    debug: Debug::Hidden,
                    gaps: &[],
                    fallback: &[],
                },
            )
            .unwrap();
            output
                .scene
                .items
                .into_iter()
                .find_map(|item| match item {
                    Item::Mesh(mesh) => Some(mesh),
                    _ => None,
                })
                .unwrap()
        };
        let original = render(&base);
        assert!(!Rc::ptr_eq(&original, &render(&detail)));
        assert!(Rc::ptr_eq(&original, &render(&base)));
    }

    #[test]
    fn places_use_transparent_discs() {
        for kind in [config::Kind::Dark, config::Kind::Light] {
            let settings = config::load(kind).unwrap();
            let data = Dataset::parse(include_bytes!("../data/einstein.json")).unwrap();
            let geography = geography();
            let output = build_scene(
                &mut sculptor::MeshCache::new(),
                &composer::build(&data, Some("einstein-miracle-year")).unwrap(),
                &SceneConfig {
                    settings: &settings,
                    geography: &geography,
                    font: FontId(0),
                    viewport: Vec2::new(800.0, 600.0),
                    timeline_offset: 0.0,
                    debug: Debug::Hidden,
                    gaps: &[],
                    fallback: &[],
                },
            )
            .unwrap();
            for (index, target) in &output.bindings {
                let Target::Place(_, point) = target else {
                    continue;
                };
                if matches!(&output.scene.items[*index], Item::Text(_)) {
                    continue;
                }
                let Item::Dot(dot) = &output.scene.items[*index] else {
                    panic!("place marker must be a disc")
                };
                assert_eq!(dot.radius, settings.layout.map.marker_size * 0.5);
                assert_eq!(dot.color[3], 0.5);
                assert_eq!(dot.transform.translation, *point);
                assert_eq!(dot.transform.space, Space::Overlay);
                let Item::Text(label) = &output.scene.items[index + 1] else {
                    panic!("missing place name")
                };
                assert_eq!(label.transform.space, Space::Overlay);
                assert_eq!(label.transform.translation, *point);
                assert_eq!(
                    label.transform.offset,
                    Vec2::new(dot.radius + settings.layout.text.label_gap, dot.radius)
                );
                assert!(settings.layout.text.label_gap < dot.radius);
            }
        }
    }

    #[test]
    fn terrain_preserves_event_heights() {
        let settings = config::load(config::Kind::Light).unwrap();
        let data = Dataset::parse(include_bytes!("../data/einstein.json")).unwrap();
        let geography = geography();
        let output = build_scene(
            &mut sculptor::MeshCache::new(),
            &composer::build(&data, None).unwrap(),
            &SceneConfig {
                settings: &settings,
                geography: &geography,
                font: FontId(0),
                viewport: Vec2::new(1280.0, 800.0),
                timeline_offset: 0.0,
                debug: Debug::Hidden,
                gaps: &[],
                fallback: &[],
            },
        )
        .unwrap();
        let start = data
            .events
            .iter()
            .map(|event| event.date.value)
            .fold(f64::INFINITY, f64::min);
        let end = data
            .events
            .iter()
            .map(|event| event.date.value)
            .fold(f64::NEG_INFINITY, f64::max);
        let style = &settings.layout;
        let mut highest = 0.0_f32;
        for (index, item) in output.scene.items.iter().enumerate() {
            match item {
                Item::Sphere(sphere) => {
                    let Target::Entry(id) = &output.bindings[&index] else {
                        panic!("missing event")
                    };
                    let event = data.events.iter().find(|event| &event.id == id).unwrap();
                    let expected = style.events.height_base
                        + ((event.date.value - start) / (end - start)) as f32
                            * style.events.height_span;
                    assert_eq!(sphere.center.y, expected);
                }
                Item::Mesh(mesh) => {
                    assert!(!output.bindings.contains_key(&index));
                    for vertex in mesh.triangles.iter().flatten() {
                        highest = highest.max(vertex.position.y);
                    }
                }
                _ => {}
            }
        }
        // The fixture peaks at 1,500 m, drawn at the map's own scale.
        let units_per_meter = style.map.width / 360.0 / 111_195.0;
        assert!((f64::from(highest) / units_per_meter - 1_500.0).abs() < 1.0);
        assert!(highest < style.events.height_base);
    }

    #[test]
    fn light_events_are_blue() {
        let settings = config::load(config::Kind::Light).unwrap();
        let data = Dataset::parse(include_bytes!("../data/einstein.json")).unwrap();
        let geography = geography();
        let selected = "einstein-miracle-year";
        let output = build_scene(
            &mut sculptor::MeshCache::new(),
            &composer::build(&data, Some(selected)).unwrap(),
            &SceneConfig {
                settings: &settings,
                geography: &geography,
                font: FontId(0),
                viewport: Vec2::new(800.0, 500.0),
                timeline_offset: 0.0,
                debug: Debug::Hidden,
                gaps: &[],
                fallback: &[],
            },
        )
        .unwrap();
        let mut world = 0;
        let mut hud = 0;
        let mut red = 0;
        let mut blue = 0;
        for (index, target) in &output.bindings {
            let Target::Entry(id) = target else { continue };
            let color = match &output.scene.items[*index] {
                Item::Sphere(sphere) => {
                    world += 1;
                    sphere.color
                }
                Item::Dot(dot) => {
                    hud += 1;
                    dot.color
                }
                _ => continue,
            };
            if id == selected {
                assert!(
                    color[0] > 0.5 && color[2] < 0.1,
                    "selected event must be red"
                );
                red += 1;
            } else {
                assert!(
                    color[2] > 0.5 && color[0] < 0.1,
                    "ordinary event must be blue"
                );
                blue += 1;
            }
        }
        assert!(world > 0 && hud > 0 && blue > 0);
        assert_eq!(red, 2);
        let Item::Text(title) = &output.scene.items[0] else {
            panic!("missing title")
        };
        assert_eq!(title.color, settings.theme.colors.ink.linear);
    }

    #[test]
    fn themes_preserve_geometry() {
        let data = Dataset::parse(include_bytes!("../data/einstein.json")).unwrap();
        let geography = geography();
        let output = |kind| {
            let settings = config::load(kind).unwrap();
            build_scene(
                &mut sculptor::MeshCache::new(),
                &composer::build(&data, Some("einstein-miracle-year")).unwrap(),
                &SceneConfig {
                    settings: &settings,
                    geography: &geography,
                    font: FontId(0),
                    viewport: Vec2::new(800.0, 500.0),
                    timeline_offset: 50.0,
                    debug: Debug::Hidden,
                    gaps: &[],
                    fallback: &[],
                },
            )
            .unwrap()
        };
        let dark = output(config::Kind::Dark);
        let light = output(config::Kind::Light);
        assert_eq!(dark.scene.items.len(), light.scene.items.len());
        assert_eq!(dark.bindings.len(), light.bindings.len());
        assert_eq!(dark.timeline.offset, light.timeline.offset);
        assert_eq!(
            dark.scene.camera.clip_from_world(1.6),
            light.scene.camera.clip_from_world(1.6)
        );
        for (dark, light) in dark.scene.items.iter().zip(&light.scene.items) {
            match (dark, light) {
                (Item::Mesh(a), Item::Mesh(b)) => {
                    assert_eq!(a.triangles.len(), b.triangles.len());
                    for (a, b) in a
                        .triangles
                        .iter()
                        .flatten()
                        .zip(b.triangles.iter().flatten())
                    {
                        assert_eq!(a.position, b.position);
                        assert_ne!(a.color, b.color);
                    }
                }
                (Item::Sphere(a), Item::Sphere(b)) => {
                    assert_eq!(a.center, b.center);
                    assert_eq!(a.radius, b.radius);
                    assert_ne!(a.color, b.color);
                }
                (Item::Text(a), Item::Text(b)) => {
                    assert_eq!(a.transform.matrix(), b.transform.matrix());
                    assert_eq!(a.spec.size, b.spec.size);
                    assert_eq!(a.spec.content, b.spec.content);
                    assert_ne!(a.color, b.color);
                }
                _ => {}
            }
        }
    }

    #[test]
    fn layout_controls_scene_sizes() {
        let data = Dataset::parse(include_bytes!("../data/einstein.json")).unwrap();
        let geography = geography();
        let mut settings = config::load(config::Kind::Light).unwrap();
        settings.layout.events.radius = 5.0;
        settings.layout.line_width = 3.0;
        settings.layout.timeline.label_size = 18.0;
        settings.theme.opacity.tubes = 0.8;
        let output = build_scene(
            &mut sculptor::MeshCache::new(),
            &composer::build(&data, None).unwrap(),
            &SceneConfig {
                settings: &settings,
                geography: &geography,
                font: FontId(0),
                viewport: Vec2::new(800.0, 500.0),
                timeline_offset: 0.0,
                debug: Debug::Hidden,
                gaps: &[],
                fallback: &[],
            },
        )
        .unwrap();
        for item in &output.scene.items {
            match item {
                Item::Sphere(sphere) => assert_eq!(sphere.radius, 5.0),
                Item::Tube(tube) => {
                    assert_eq!(tube.radius, 1.5);
                    assert_eq!(tube.color[3], 0.8);
                }
                Item::Text(text)
                    if text.transform.space == Space::Hud && text.spec.content != data.title =>
                {
                    assert_eq!(text.spec.size, 18.0);
                }
                _ => {}
            }
        }
    }

    #[test]
    fn initial_view_fits_places() {
        let settings = config::load(config::Kind::Dark).unwrap();
        let data = Dataset::parse(include_bytes!("../data/einstein.json")).unwrap();
        let geography = geography();
        for viewport in [
            Vec2::new(1280.0, 400.0),
            Vec2::new(800.0, 500.0),
            Vec2::new(390.0, 844.0),
        ] {
            let output = build_scene(
                &mut sculptor::MeshCache::new(),
                &composer::build(&data, None).unwrap(),
                &SceneConfig {
                    settings: &settings,
                    geography: &geography,
                    font: FontId(0),
                    viewport,
                    timeline_offset: 0.0,
                    debug: Debug::Hidden,
                    gaps: &[],
                    fallback: &[],
                },
            )
            .unwrap();
            let clip = output
                .scene
                .camera
                .clip_from_world(viewport.x / viewport.y)
                .unwrap();
            for (index, target) in &output.bindings {
                let point = match target {
                    Target::Place(_, point) => *point,
                    Target::Entry(_) => match &output.scene.items[*index] {
                        Item::Sphere(sphere) => sphere.center,
                        _ => continue,
                    },
                };
                let point = clip.project_point3(point);
                let pixel =
                    Vec2::new((point.x + 1.0) * viewport.x, (1.0 - point.y) * viewport.y) * 0.5;
                assert!(
                    pixel.x >= 24.0 && pixel.x <= viewport.x - 24.0,
                    "{pixel:?} in {viewport:?}"
                );
                assert!(
                    pixel.y >= 52.0 && pixel.y <= output.timeline.top - 24.0,
                    "{pixel:?} in {viewport:?}"
                );
            }
        }
    }

    #[test]
    fn build_preserves_ids() {
        let settings = config::load(config::Kind::Dark).unwrap();
        let data = Dataset::parse(include_bytes!("../data/einstein.json")).unwrap();
        let geography = geography();
        let output = build_scene(
            &mut sculptor::MeshCache::new(),
            &composer::build(&data, None).unwrap(),
            &SceneConfig {
                settings: &settings,
                geography: &geography,
                font: FontId(0),
                viewport: Vec2::new(800.0, 500.0),
                timeline_offset: 0.0,
                debug: Debug::Hidden,
                gaps: &[],
                fallback: &[],
            },
        )
        .unwrap();
        let events: std::collections::BTreeSet<_> = output
            .bindings
            .values()
            .filter_map(|target| match target {
                Target::Entry(id) => Some(id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(events.len(), data.events.len());
        assert!(events.contains("einstein-nobel"));
        assert_eq!(
            output
                .bindings
                .values()
                .filter(|target| matches!(target, Target::Place(_, _)))
                .count(),
            18
        );
        for (index, target) in &output.bindings {
            let Target::Place(id, point) = target else {
                continue;
            };
            let place = data
                .events
                .iter()
                .filter_map(|event| event.place.as_ref())
                .find(|place| &place.id == id)
                .unwrap();
            let label_index = if matches!(&output.scene.items[*index], Item::Text(_)) {
                *index
            } else {
                index + 1
            };
            assert!(
                matches!(&output.bindings[&label_index], Target::Place(label_id, label_point)
                if label_id == id && label_point == point)
            );
            let crate::scene::Item::Text(text) = &output.scene.items[label_index] else {
                panic!("expected place label");
            };
            assert_eq!(text.spec.content, place.name);
            assert_eq!(text.background, Some([0.0; 4]));
            assert!(text.transform.translation.y > 0.0 && text.transform.translation.y < 0.1);
            assert!((text.transform.rotation * glam::Vec3::Z).abs_diff_eq(glam::Vec3::Y, 0.001));
            assert_eq!(
                output
                    .scene
                    .items
                    .iter()
                    .filter(|item| matches!(item,
                crate::scene::Item::Text(label) if label.spec.content == place.name))
                    .count(),
                1
            );
        }
    }

    #[test]
    fn place_labels_pick_their_place() {
        let settings = config::load(config::Kind::Dark).unwrap();
        let mut data = Dataset::parse(include_bytes!("../data/einstein.json")).unwrap();
        let geography = geography();
        data.events
            .retain(|event| event.place.as_ref().is_some_and(|place| place.id == "ulm"));
        let viewport = Vec2::new(1280.0, 800.0);
        let mut output = build_scene(
            &mut sculptor::MeshCache::new(),
            &composer::build(&data, None).unwrap(),
            &SceneConfig {
                settings: &settings,
                geography: &geography,
                font: FontId(0),
                viewport,
                timeline_offset: 0.0,
                debug: Debug::Hidden,
                gaps: &[],
                fallback: &[],
            },
        )
        .unwrap();
        let (index, label) = output
            .scene
            .items
            .iter_mut()
            .enumerate()
            .find_map(|(index, item)| match item {
                Item::Text(text) if text.transform.space == Space::Overlay => Some((index, text)),
                _ => None,
            })
            .unwrap();
        label.layout = Some(crate::text::TextLayout {
            glyphs: Vec::new().into(),
            bounds: [100.0, 27.0],
        });
        let transform = label.transform;
        let Target::Place(_, place) = output.bindings[&index] else {
            unreachable!()
        };

        for orbit in [Vec2::ZERO, Vec2::new(0.2, 0.25)] {
            output.scene.camera.orbit(orbit);
            let mut expected = None;
            for scroll in [0.0, -500.0, 900.0] {
                output.scene.camera.zoom(scroll);
                let projection = output
                    .scene
                    .camera
                    .clip_from_world(viewport.x / viewport.y)
                    .unwrap();
                let clip = transform.clip_from_local(projection, viewport);
                let anchor = projection.project_point3(place);
                let origin = clip.project_point3(glam::Vec3::ZERO);
                let offset = (origin - anchor).truncate() * viewport * 0.5;
                if let Some(expected) = expected {
                    assert!(offset.abs_diff_eq(expected, 0.001));
                } else if orbit == Vec2::ZERO {
                    assert!(offset.abs_diff_eq(transform.offset, 0.001));
                    let width = (clip.project_point3(glam::Vec3::X * 100.0) - origin).truncate()
                        * viewport
                        * 0.5;
                    assert!((width.length() - 100.0 * settings.layout.text.scale).abs() < 0.001);
                }
                expected = Some(offset);

                let point = clip
                    .project_point3(glam::Vec3::new(50.0, -13.5, 0.0))
                    .truncate();
                let hit = output
                    .scene
                    .pick(point, viewport, |index| {
                        output.bindings.contains_key(&index)
                    })
                    .unwrap();
                assert_eq!(hit.item, index);
                assert!(
                    matches!(&output.bindings[&hit.item], Target::Place(id, center) if id == "ulm" && *center == place)
                );
            }
        }
    }

    #[test]
    fn timeline_labels_bind_events() {
        let settings = config::load(config::Kind::Dark).unwrap();
        let data = Dataset::parse(include_bytes!("../data/einstein.json")).unwrap();
        let geography = geography();
        for offset in [0.0, f32::MAX] {
            let mut output = build_scene(
                &mut sculptor::MeshCache::new(),
                &composer::build(&data, None).unwrap(),
                &SceneConfig {
                    settings: &settings,
                    geography: &geography,
                    font: FontId(0),
                    viewport: Vec2::new(320.0, 500.0),
                    timeline_offset: offset,
                    debug: Debug::Hidden,
                    gaps: &[],
                    fallback: &[],
                },
            )
            .unwrap();
            let mut labels = Vec::new();
            for (index, item) in output.scene.items.iter_mut().enumerate() {
                let Item::Text(text) = item else {
                    continue;
                };
                if text.transform.space != Space::Hud
                    || text.transform.rotation == glam::Quat::IDENTITY
                {
                    continue;
                }

                let Some(Target::Entry(id)) = output.bindings.get(&index) else {
                    panic!("timeline label must select its event");
                };
                let event = data.events.iter().find(|event| &event.id == id).unwrap();
                assert!(text.spec.content.starts_with(&event.date.label));
                assert_eq!(text.background, Some([0.0; 4]));
                text.layout = Some(crate::text::TextLayout {
                    glyphs: Vec::new().into(),
                    bounds: [80.0, 16.0],
                });
                labels.push((
                    index,
                    text.transform
                        .matrix()
                        .transform_point3(glam::Vec3::new(40.0, -8.0, 0.0)),
                ));
            }
            assert!(!labels.is_empty());

            output.scene.camera.orbit(Vec2::new(0.2, 0.1));
            output.scene.camera.pan(Vec2::new(0.1, -0.2));
            output.scene.camera.zoom(-250.0);
            for (index, point) in labels {
                let ndc = Vec2::new(point.x / 320.0 * 2.0 - 1.0, point.y / 500.0 * 2.0 + 1.0);
                assert_eq!(
                    output
                        .scene
                        .pick(ndc, Vec2::new(320.0, 500.0), |_| true)
                        .unwrap()
                        .item,
                    index
                );
            }
        }
    }

    #[test]
    fn selection_highlights_both_views() {
        let settings = config::load(config::Kind::Dark).unwrap();
        let data = Dataset::parse(include_bytes!("../data/einstein.json")).unwrap();
        let geography = geography();
        let viewport = Vec2::new(800.0, 500.0);
        for selected in [None, Some("einstein-miracle-year"), Some("einstein-nobel")] {
            let mut output = build_scene(
                &mut sculptor::MeshCache::new(),
                &composer::build(&data, selected).unwrap(),
                &SceneConfig {
                    settings: &settings,
                    geography: &geography,
                    font: FontId(0),
                    viewport,
                    timeline_offset: 0.0,
                    debug: Debug::Hidden,
                    gaps: &[],
                    fallback: &[],
                },
            )
            .unwrap();
            // Fixed HUD text is limited to the title and selected-event details.
            assert_eq!(
                output
                    .scene
                    .items
                    .iter()
                    .filter(|item| matches!(item,
                        Item::Text(text) if text.transform.space == Space::Hud
                            && text.transform.rotation == glam::Quat::IDENTITY
                    ))
                    .count(),
                1 + usize::from(selected.is_some())
            );
            assert_eq!(
                output
                    .bindings
                    .iter()
                    .filter(|(index, target)| {
                        matches!(target, Target::Entry(_))
                            && matches!(&output.scene.items[**index], Item::Text(_))
                    })
                    .count(),
                data.events.len()
            );
            let mut hud_count = 0;
            let mut world_count = 0;
            let mut selected_dots = Vec::new();
            for (index, target) in &output.bindings {
                let Target::Entry(id) = target else {
                    continue;
                };
                let (space, position, radius, color) = match &output.scene.items[*index] {
                    Item::Dot(dot) => (
                        dot.transform.space,
                        dot.transform.translation,
                        dot.radius,
                        dot.color,
                    ),
                    Item::Sphere(sphere) => {
                        (Space::World, sphere.center, sphere.radius, sphere.color)
                    }
                    _ => continue,
                };
                let event = data.events.iter().find(|event| &event.id == id).unwrap();
                if space == Space::World {
                    world_count += 1;
                    assert!(event.place.is_some());
                    assert_eq!(
                        radius,
                        if selected == Some(id.as_str()) {
                            6.0
                        } else {
                            4.0
                        }
                    );
                } else {
                    hud_count += 1;
                    assert_eq!(position.y, -472.0);
                    assert_eq!(
                        radius,
                        if selected == Some(id.as_str()) {
                            6.0
                        } else {
                            4.0
                        }
                    );
                    let ndc = Vec2::new(
                        position.x / viewport.x * 2.0 - 1.0,
                        position.y / viewport.y * 2.0 + 1.0,
                    );
                    let hit = output.scene.pick(ndc, viewport, |_| true).unwrap();
                    assert!(
                        matches!(&output.bindings[&hit.item], Target::Entry(hit_id) if hit_id == id)
                    );
                }
                if selected == Some(id.as_str()) {
                    selected_dots.push(color);
                }
            }
            assert_eq!(hud_count, data.events.len());
            assert_eq!(
                world_count,
                data.events
                    .iter()
                    .filter(|event| event.place.is_some())
                    .count()
            );
            if let Some(id) = selected {
                let event = data.events.iter().find(|event| event.id == id).unwrap();
                assert_eq!(
                    selected_dots.len(),
                    if event.place.is_some() { 2 } else { 1 }
                );
                assert!(selected_dots.iter().all(|color| *color == selected_dots[0]));
                let label = output
                    .bindings
                    .iter()
                    .find_map(
                        |(index, target)| match (target, &output.scene.items[*index]) {
                            (Target::Entry(event_id), Item::Text(text)) if event_id == id => {
                                Some(text)
                            }
                            _ => None,
                        },
                    )
                    .unwrap();
                assert_eq!(label.color, selected_dots[0]);
            }
            let panes: Vec<_> = output
                .scene
                .items
                .iter()
                .filter_map(|item| match item {
                    Item::Text(text) if text.background.is_some_and(|color| color[3] > 0.0) => {
                        Some(text)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(panes.len(), usize::from(selected.is_some()));
            if let Some(id) = selected {
                let event = data.events.iter().find(|event| event.id == id).unwrap();
                let pane = panes[0];
                assert_eq!(pane.transform.space, Space::Hud);
                assert_eq!(pane.color[3], 1.0);
                assert_eq!(pane.background.unwrap()[3], 1.0);
                assert_eq!(
                    pane.spec.content,
                    format!(
                        "{} · {}{}",
                        event.date.label,
                        event.title,
                        if event.place.is_none() {
                            " · place unknown"
                        } else {
                            ""
                        }
                    )
                );
            }
            assert_eq!(
                output
                    .scene
                    .items
                    .iter()
                    .filter(|item| matches!(item,
                Item::Text(text) if text.transform.space == Space::Overlay))
                    .count(),
                9
            );

            // HUD dots stay selectable after all camera operations.
            output.scene.camera.orbit(Vec2::new(0.2, 0.1));
            output.scene.camera.pan(Vec2::new(0.1, -0.2));
            output.scene.camera.zoom(-250.0);
            output.scene.camera.focus(glam::Vec3::new(3.0, 2.0, 1.0));
            for (index, target) in &output.bindings {
                let Target::Entry(id) = target else {
                    continue;
                };
                let Item::Dot(dot) = &output.scene.items[*index] else {
                    continue;
                };
                if dot.transform.space != Space::Hud {
                    continue;
                }
                let ndc = Vec2::new(
                    dot.transform.translation.x / viewport.x * 2.0 - 1.0,
                    dot.transform.translation.y / viewport.y * 2.0 + 1.0,
                );
                let hit = output.scene.pick(ndc, viewport, |_| true).unwrap();
                assert!(
                    matches!(&output.bindings[&hit.item], Target::Entry(hit_id) if hit_id == id)
                );
            }
        }
    }

    #[test]
    fn scrolling_keeps_hud_text_fixed() {
        let settings = config::load(config::Kind::Dark).unwrap();
        let data = Dataset::parse(include_bytes!("../data/einstein.json")).unwrap();
        let geography = geography();
        for viewport in [Vec2::new(320.0, 500.0), Vec2::new(600.0, 800.0)] {
            let composition = composer::build(&data, Some("einstein-miracle-year")).unwrap();
            let mut config = SceneConfig {
                settings: &settings,
                geography: &geography,
                font: FontId(0),
                viewport,
                timeline_offset: 0.0,
                debug: Debug::Hidden,
                gaps: &[],
                fallback: &[],
            };
            let first =
                build_scene(&mut sculptor::MeshCache::new(), &composition, &config).unwrap();
            config.timeline_offset = f32::MAX;
            let last = build_scene(&mut sculptor::MeshCache::new(), &composition, &config).unwrap();
            assert_eq!(last.timeline.offset, last.timeline.max_offset);
            let text: Vec<_> = first
                .scene
                .items
                .iter()
                .filter_map(|item| match item {
                    Item::Text(text)
                        if text.transform.space == Space::Overlay
                            || text.transform.rotation == glam::Quat::IDENTITY =>
                    {
                        Some(text)
                    }
                    _ => None,
                })
                .collect();
            let scrolled: Vec<_> = last
                .scene
                .items
                .iter()
                .filter_map(|item| match item {
                    Item::Text(text)
                        if text.transform.space == Space::Overlay
                            || text.transform.rotation == glam::Quat::IDENTITY =>
                    {
                        Some(text)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(text.len(), scrolled.len());
            for (a, b) in text.iter().zip(scrolled) {
                assert_eq!(a.spec.content, b.spec.content);
                assert_eq!(a.transform.matrix(), b.transform.matrix());
            }
            let first_dot = first
                .scene
                .items
                .iter()
                .find_map(|item| match item {
                    Item::Dot(dot) if dot.transform.space == Space::Hud => Some(dot),
                    _ => None,
                })
                .unwrap();
            assert_eq!(first_dot.transform.translation.y, -viewport.y + 28.0);
            let last_dot = last
                .scene
                .items
                .iter()
                .rev()
                .find_map(|item| match item {
                    Item::Dot(dot) if dot.transform.space == Space::Hud => Some(dot),
                    _ => None,
                })
                .unwrap();
            assert!((last_dot.transform.translation.x - (viewport.x - 184.0)).abs() < 0.001);

            // Scrolling exposes every event, including those without a location.
            let mut seen = std::collections::BTreeSet::new();
            for step in 0..=first.timeline.max_offset.ceil() as usize {
                config.timeline_offset = step as f32;
                let output =
                    build_scene(&mut sculptor::MeshCache::new(), &composition, &config).unwrap();
                for (index, target) in &output.bindings {
                    if let (Target::Entry(id), Item::Dot(dot)) =
                        (target, &output.scene.items[*index])
                        && dot.transform.space == Space::Hud
                    {
                        seen.insert(id.clone());
                    }
                }
            }
            assert_eq!(seen.len(), data.events.len());
            let empty = Vec2::new(0.0, 1.0 - (viewport.y - 8.0) / viewport.y * 2.0);
            let hit = first.scene.pick(empty, viewport, |_| true).unwrap();
            assert!(!first.bindings.contains_key(&hit.item));
            assert!(matches!(&first.scene.items[hit.item], Item::Plane(plane)
                if plane.transform.space == Space::Hud));
        }
    }

    fn store() -> TileStore {
        TileStore {
            loaded: BTreeMap::new(),
            frame: 0,
            #[cfg(target_arch = "wasm32")]
            idle_loaders: Vec::new(),
            loading: Vec::new(),
            failed: Vec::new(),
        }
    }

    fn geography() -> Vec<geography::TileData> {
        vec![geography::fixture(
            &[
                [
                    [-180.0, -90.0, 100.0],
                    [180.0, -90.0, 1500.0],
                    [180.0, 90.0, 100.0],
                ],
                [
                    [-180.0, -90.0, 100.0],
                    [180.0, 90.0, 100.0],
                    [-180.0, 90.0, 100.0],
                ],
            ],
            &[],
        )]
    }
}
