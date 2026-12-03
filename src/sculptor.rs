use {
    crate::{
        camera::{Camera, CameraConfig},
        composer::{Composition, Emphasis, Entry},
        config,
        geography::{LabelKind, TileData},
        scene::{
            Anchor, Dot, Item, MapLabel, Mesh, MeshVertex, Plane, Scene, SceneConfig, Space,
            Sphere, Text, Transform, Tube,
        },
        text::{FontId, TextSpec},
        tile_selection::MapFrame,
        tiles::TileInfo,
    },
    glam::{Quat, Vec2, Vec3, Vec3Swizzles},
    std::{
        collections::{BTreeMap, HashMap},
        rc::Rc,
    },
    thiserror::Error,
};

pub(crate) struct Output {
    pub(crate) scene: Scene,
    pub(crate) map_frame: Option<MapFrame>,
    pub(crate) bindings: HashMap<usize, Target>,
    pub(crate) timeline: Timeline,
}

pub(crate) type MeshCache = BTreeMap<TileInfo, TileMeshes>;

pub(crate) struct TileMeshes {
    pub(crate) meshes: Vec<Rc<Mesh>>,
    // Highest drawn point in world units.
    peak: f32,
}

// Stands in for a tile that is not ready, using a piece cut from a coarser one.
pub(crate) struct Gap {
    pub(crate) area: TileInfo,
    pub(crate) source: TileData,
    meshes: TileMeshes,
}

pub(crate) struct Timeline {
    pub(crate) top: f32,
    pub(crate) offset: f32,
    pub(crate) max_offset: f32,
}

pub(crate) enum Target {
    Entry(String),
    Place(String, Vec3),
}

pub(crate) struct Config<'a> {
    pub(crate) settings: &'a config::Config,
    pub(crate) font: FontId,
    pub(crate) viewport: Vec2,
    pub(crate) timeline_offset: f32,
    pub(crate) debug: Debug,
    pub(crate) gaps: &'a [Gap],
}

// Tile outlines and IDs drawn over the map.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Debug {
    Shown,
    Hidden,
}

#[derive(Debug, Error)]
pub(crate) enum BuildError {
    #[error("Invalid scene viewport")]
    InvalidViewport,
}

pub(crate) fn build(
    cache: &mut MeshCache,
    composition: &Composition,
    map: Option<&[TileData]>,
    config: &Config<'_>,
) -> Result<Output, BuildError> {
    if !config.viewport.is_finite()
        || config.viewport.min_element() <= 0.0
        || !config.timeline_offset.is_finite()
    {
        return Err(BuildError::InvalidViewport);
    }
    let settings = config.settings;
    let layout = &settings.layout;
    let colors = &settings.theme.colors;
    let opacity = &settings.theme.opacity;

    let mut items = Vec::new();
    let mut bindings = HashMap::new();
    text(
        &mut items,
        &composition.title,
        Transform {
            space: Space::Hud,
            offset: Vec2::ZERO,
            translation: Vec3::new(layout.timeline.margin, -layout.timeline.margin, 0.0),
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        },
        None,
        config,
        colors.ink.linear,
        None,
    );
    let floor_rotation = Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2);
    let mut outlines = Vec::new();
    let projection = if let Some(map) = map {
        let projection = Projection::world(settings);
        let elevation_scale = projection.elevation_scale();
        grid(&mut items, &projection, settings);
        for tile in map {
            let prepared = cache
                .entry(tile.id)
                .or_insert_with(|| TileMeshes::build(tile, settings));
            items.extend(prepared.meshes.iter().cloned().map(Item::Mesh));
            outlines.push((tile.id, prepared.peak));
        }
        for gap in config.gaps {
            items.extend(gap.meshes.meshes.iter().cloned().map(Item::Mesh));
            outlines.push((gap.area, gap.meshes.peak));
        }

        // Event places take precedence over other names; a selected one has rank zero.
        let event_ranks = composition.strand.len() as u32 + 1;
        for marker in &composition.places {
            let elevation = ground_height(map, config, [marker.longitude, marker.latitude]);
            let point = projection.project(marker.latitude, marker.longitude)
                + Vec3::Y * (elevation as f32 * elevation_scale);
            let color = if marker.emphasis == Emphasis::Selected {
                colors.accent.linear
            } else {
                colors.muted.linear
            };
            bindings.insert(items.len(), Target::Place(marker.id.clone(), point));
            items.push(Item::Dot(Dot {
                transform: Transform {
                    space: Space::Overlay,
                    offset: Vec2::ZERO,
                    translation: point,
                    rotation: floor_rotation,
                    scale: Vec3::ONE,
                },
                radius: layout.map.marker_size * 0.5,
                color: [color[0], color[1], color[2], color[3] * opacity.places],
            }));
            // Keep names close to the right of their discs, visible above the terrain.
            bindings.insert(items.len(), Target::Place(marker.id.clone(), point));
            let selected = marker.emphasis == Emphasis::Selected;
            let events = composition
                .strand
                .iter()
                .filter(|entry| entry.place.as_ref().is_some_and(|p| p.id == marker.id))
                .count() as u32;
            let mut name = floor_text(
                &marker.label,
                point,
                MapLabel {
                    // Where names collide, prefer the place with more events.
                    rank: if selected { 0 } else { event_ranks - events },
                    anchor: Anchor::TopLeft,
                    dot: None,
                },
                config,
                if selected { color } else { colors.ink.linear },
            );
            name.transform.offset = Vec2::new(
                layout.map.marker_size * 0.5 + layout.text.label_gap,
                layout.map.marker_size * 0.5,
            );
            name.background = Some([0.0; 4]);
            items.push(Item::Text(name));
        }

        // Name cities and waters from the drawn tiles, and from the drawn part of gap sources.
        let names = map.iter().flat_map(|tile| tile.labels.iter());
        let gap_names = config.gaps.iter().flat_map(|gap| {
            let labels = gap.source.labels.iter();
            labels.filter(|label| gap.contains([label.position[0], label.position[1]]))
        });
        for label in names.chain(gap_names) {
            let [longitude, latitude, elevation] = label.position;
            // Fade other names so event places stand out.
            let [red, green, blue, _] = match label.kind {
                LabelKind::Place => colors.muted.linear,
                LabelKind::Water => colors.water_label.linear,
            };
            let color = [red, green, blue, opacity.labels];
            let rank = event_ranks + 1 + label.rank;
            let mut name = floor_text(
                &label.name,
                projection.project(latitude, longitude)
                    + Vec3::Y * (elevation as f32 * elevation_scale),
                MapLabel {
                    rank,
                    anchor: Anchor::Center,
                    dot: None,
                },
                config,
                color,
            );
            // Mark the exact position of cities, with the name to the right.
            if label.kind == LabelKind::Place {
                let dot = Dot {
                    transform: Transform {
                        scale: Vec3::ONE,
                        ..name.transform
                    },
                    radius: CITY_DOT_RADIUS_PX,
                    color,
                };
                name.label = Some(MapLabel {
                    rank,
                    anchor: Anchor::Left,
                    dot: Some(dot),
                });
                name.transform.offset.x = CITY_DOT_RADIUS_PX + layout.text.label_gap;
            }
            items.push(Item::Text(name));
        }
        Some(projection)
    } else {
        None
    };

    let start = composition.strand.first().map_or(0.0, |entry| entry.time);
    let span =
        (composition.strand.last().map_or(start, |entry| entry.time) - start).max(MIN_TIME_SPAN);
    let mut previous = None;
    for entry in &composition.strand {
        let height = layout.events.height_base
            + ((entry.time - start) / span) as f32 * layout.events.height_span;
        let color = if entry.emphasis == Emphasis::Selected {
            colors.selected_event.linear
        } else {
            colors.event.linear
        };
        let (Some(place), Some(projection), Some(map)) = (&entry.place, &projection, map) else {
            // Keep unknown events on the HUD while joining the surrounding located dots.
            continue;
        };
        let elevation = ground_height(map, config, [place.longitude, place.latitude]);
        let ground = projection.project(place.latitude, place.longitude)
            + Vec3::Y * (elevation as f32 * projection.elevation_scale());
        // Keep event positions in world units; rendering sizes dots and tubes in pixels.
        let point = Vec3::new(ground.x, height, ground.z);
        // Lifts shrink with zoom, so events stay in view close to the ground.
        let lift = point.y - ground.y;
        tube(
            &mut items,
            [ground, point],
            [0.0, lift],
            colors.stem.linear,
            settings,
        );
        if let Some((previous, previous_lift)) = previous {
            tube(
                &mut items,
                [previous, point],
                [previous_lift, lift],
                colors.accent.linear,
                settings,
            );
        }
        previous = Some((point, lift));
        bindings.insert(items.len(), Target::Entry(entry.id.clone()));
        items.push(Item::Sphere(Sphere {
            center: point,
            lift,
            radius: layout.events.radius
                * if entry.emphasis == Emphasis::Selected {
                    layout.selected_scale
                } else {
                    1.0
                },
            color,
        }));
    }

    // Reserve space beyond the last dot for its angled label.
    let width =
        (config.viewport.x - layout.timeline.margin * 2.0 - layout.timeline.label_room).max(0.0);
    let positions = timeline_positions(&composition.strand, width, &layout.timeline);
    let max_offset = (positions.last().copied().unwrap_or(0.0) - width).max(0.0);
    let offset = config.timeline_offset.clamp(0.0, max_offset);
    // Leave clearance above the map credits.
    const CREDIT_GAP_PX: f32 = 4.0;
    let baseline = -config.viewport.y + layout.timeline.margin + CREDIT_GAP_PX;
    let top = (config.viewport.y - layout.timeline.height - CREDIT_GAP_PX).max(0.0);
    // Empty timeline clicks must not select the world beneath the HUD.
    items.push(Item::Plane(Plane {
        transform: Transform {
            space: Space::Hud,
            offset: Vec2::ZERO,
            translation: Vec3::new(
                config.viewport.x * 0.5,
                -(top + config.viewport.y) * 0.5,
                0.0,
            ),
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        },
        size: Vec2::new(config.viewport.x, config.viewport.y - top),
        color: [0.0; 4],
    }));
    let line_width = (positions.last().copied().unwrap_or(0.0) - offset).min(width);
    if line_width > 0.0 {
        items.push(Item::Plane(Plane {
            transform: Transform {
                space: Space::Hud,
                offset: Vec2::ZERO,
                translation: Vec3::new(layout.timeline.margin + line_width * 0.5, baseline, 0.0),
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            },
            size: Vec2::new(line_width, layout.timeline.line_width),
            color: colors.muted.linear,
        }));
    }
    for (entry, x) in composition.strand.iter().zip(positions) {
        let x = x - offset;
        if x < 0.0 || x > width {
            continue;
        }
        let position = Vec3::new(layout.timeline.margin + x, baseline, 0.0);
        bindings.insert(items.len(), Target::Entry(entry.id.clone()));
        items.push(Item::Dot(Dot {
            transform: Transform {
                space: Space::Hud,
                offset: Vec2::ZERO,
                translation: position,
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            },
            radius: layout.timeline.dot_radius
                * if entry.emphasis == Emphasis::Selected {
                    layout.selected_scale
                } else {
                    1.0
                },
            color: if entry.emphasis == Emphasis::Selected {
                colors.selected_event.linear
            } else {
                colors.event.linear
            },
        }));
        // Keep small dots easy to select without changing their visible spacing.
        bindings.insert(items.len(), Target::Entry(entry.id.clone()));
        items.push(Item::Plane(Plane {
            transform: Transform {
                space: Space::Hud,
                offset: Vec2::ZERO,
                translation: position,
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            },
            size: Vec2::splat(layout.timeline.min_gap),
            color: [0.0; 4],
        }));
        let label = format!("{} · {}", entry.date, entry.label);
        let mut chars = label.chars();
        let mut content: String = chars.by_ref().take(layout.timeline.label_limit).collect();
        if chars.next().is_some() {
            content.pop();
            content.push('…');
        }
        bindings.insert(items.len(), Target::Entry(entry.id.clone()));
        items.push(Item::Text(Text {
            transform: Transform {
                space: Space::Hud,
                offset: Vec2::ZERO,
                translation: position + Vec3::Y * layout.timeline.min_gap,
                rotation: Quat::from_rotation_z(layout.timeline.label_angle.to_radians()),
                scale: Vec3::ONE,
            },
            spec: TextSpec {
                content,
                font: config.font,
                size: layout.timeline.label_size,
                max_width: None,
            },
            // Keep the selected label visible and match its highlighted dot.
            color: if entry.emphasis == Emphasis::Selected {
                colors.selected_event.linear
            } else {
                colors.muted.linear
            },
            background: Some([0.0; 4]),
            label: None,
            layout: None,
        }));
    }
    if let Some(entry) = composition
        .strand
        .iter()
        .find(|entry| entry.emphasis == Emphasis::Selected)
    {
        let label = format!(
            "{} · {}{}",
            entry.date,
            entry.label,
            if entry.place.is_none() {
                " · place unknown"
            } else {
                ""
            }
        );
        text(
            &mut items,
            &label,
            Transform {
                space: Space::Hud,
                offset: Vec2::ZERO,
                translation: Vec3::new(
                    layout.timeline.margin,
                    baseline + layout.timeline.height - layout.timeline.line_height,
                    0.0,
                ),
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            },
            None,
            config,
            colors.accent.linear,
            Some(colors.panel.linear),
        );
    }

    if let (Debug::Shown, Some(projection)) = (config.debug, &projection) {
        // Flat outlines above each tile's highest point stay visible without draping.
        for (id, peak) in outlines {
            let height = Vec3::Y * (peak + projection.water_offset(id));
            outline_tile(&mut items, id, projection, height, config);
        }
    }

    // Fit the map and raised events between the title and timeline, including on wide views.
    let half_size = projection.as_ref().map_or(Vec2::ONE, |projection| {
        let corner = projection.project(-90.0, 180.0);
        Vec2::new(corner.x, corner.z)
    });
    let fov = layout.field_of_view.to_radians();
    let focal_length = config.viewport.y / (2.0 * (fov * 0.5).tan());
    let map_top = layout.timeline.margin + layout.timeline.line_height;
    let map_bottom = (top - layout.timeline.margin).max(map_top + 1.0);
    let top_slope = (config.viewport.y * 0.5 - map_top) / focal_length;
    let bottom_slope = (map_bottom - config.viewport.y * 0.5) / focal_length;
    let height = layout.events.height_base + layout.events.height_span;
    let bottom_height = if bottom_slope >= 0.0 { height } else { 0.0 };
    let distance = ((2.0 * half_size.y + top_slope * height + bottom_slope * bottom_height)
        / (top_slope + bottom_slope))
        .max(
            half_size.x * 2.0 * focal_length
                / (config.viewport.x - 2.0 * layout.timeline.margin).max(1.0)
                + height,
        );
    let north = top_slope * (distance - height) - half_size.y;
    let south = half_size.y - bottom_slope * (distance - bottom_height);
    let focus = Vec3::new(0.0, 0.0, (north + south) * 0.5);
    let camera = Camera::new(CameraConfig {
        position: focus + Vec3::Y * distance,
        focus,
        vertical_fov: fov,
        near: distance * NEAR_RATIO,
        far: (distance + 1.0).max(200.0),
    });

    Ok(Output {
        map_frame: projection.map(|p| MapFrame {
            origin: [0.0, 0.0],
            units_per_degree: p.scale,
            elevation_units_per_meter: f64::from(p.elevation_scale()),
            // Tiles must be selectable before their own heights are known.
            elevation_range_m: EARTH_ELEVATION_M,
        }),
        scene: Scene::new(SceneConfig { camera, items }),
        bindings,
        timeline: Timeline {
            top,
            offset,
            max_offset,
        },
    })
}

impl TileMeshes {
    pub(crate) fn build(tile: &TileData, settings: &config::Config) -> Self {
        let layout = &settings.layout;
        let colors = &settings.theme.colors;
        let projection = Projection::world(settings);
        let elevation_scale = projection.elevation_scale();
        let water_offset = projection.water_offset(tile.id);
        let style = &layout.map.terrain;
        // Coarse tiles have gentler slopes, so each zoom has its own exaggeration.
        let ends = &style.slope_exaggeration;
        let level = f32::from(tile.id.zoom.clamp(MIN_ZOOM, MAX_ZOOM) - MIN_ZOOM)
            / f32::from(MAX_ZOOM - MIN_ZOOM);
        let exaggeration = ends.min_zoom + (ends.max_zoom - ends.min_zoom) * level;
        let steepness = exaggeration / METERS_PER_DEGREE as f32;
        let light = Vec3::from_array(style.light).normalize();
        let mut peak = 0.0_f32;
        let mut land = Vec::new();
        let mut water = Vec::new();
        let meshes = std::iter::once((&tile.terrain.mesh, LAND_OFFSET))
            .chain(tile.water.iter().map(|mesh| (mesh.as_ref(), water_offset)));
        for (mesh, height) in meshes {
            let (faces, color) = if height == LAND_OFFSET {
                (&mut land, colors.land.linear)
            } else {
                (&mut water, colors.water.linear)
            };
            faces.reserve(mesh.indices.len());
            for indices in &mesh.indices {
                let triangle = indices.map(|i| mesh.vertices[i as usize]);
                let points = triangle.map(|[longitude, latitude, elevation]| {
                    projection.project(latitude, longitude)
                        + Vec3::Y * (elevation as f32 * elevation_scale + height)
                });
                for point in points {
                    peak = peak.max(point.y);
                }
                // Light each vertex by its own normal, so brightness blends across faces.
                // Normals and light point east, north, and up.
                let factors = if height == LAND_OFFSET {
                    indices.map(|i| {
                        let [east, north] = tile.terrain.slopes[i as usize];
                        let normal =
                            Vec3::new(-east * steepness, -north * steepness, 1.0).normalize();
                        style.ambient + (1.0 - style.ambient) * normal.dot(light).max(0.0)
                    })
                } else {
                    [1.0; 3]
                };
                faces.push(std::array::from_fn(|index| {
                    let tint = if height == LAND_OFFSET {
                        ((triangle[index][2] as f32 - LAND_TINT_START_M)
                            / (LAND_TINT_END_M - LAND_TINT_START_M))
                            .clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    // Interpolate adjacent palette stops without changing the terrain mesh.
                    let palette = [
                        color,
                        colors.foothill.linear,
                        colors.highland.linear,
                        colors.peak.linear,
                    ];
                    let tint = tint * (palette.len() - 1) as f32;
                    let stop = (tint as usize).min(palette.len() - 2);
                    let (low, high, tint) = (palette[stop], palette[stop + 1], tint - stop as f32);
                    let mut color = std::array::from_fn(|channel| {
                        low[channel] + (high[channel] - low[channel]) * tint
                    });
                    for channel in &mut color[..3] {
                        *channel = (*channel * factors[index]).clamp(0.0, 1.0);
                    }
                    MeshVertex {
                        position: points[index],
                        color,
                    }
                }));
            }
        }
        let meshes = [land, water]
            .into_iter()
            .filter(|faces| !faces.is_empty())
            .map(|triangles| Rc::new(Mesh::new(triangles)))
            .collect();
        Self { meshes, peak }
    }
}

impl Gap {
    pub(crate) fn build(
        cache: &mut MeshCache,
        area: TileInfo,
        source: &TileData,
        settings: &config::Config,
    ) -> Self {
        let [west, south, east, north] = area.bounds();
        let projection = Projection::world(settings);
        let corners = [(north, west), (south, east)]
            .map(|(latitude, longitude)| projection.project(latitude, longitude).xz());
        let meshes: Vec<_> = cache
            .entry(source.id)
            .or_insert_with(|| TileMeshes::build(source, settings))
            .meshes
            .iter()
            .map(|mesh| Rc::new(mesh.crop(corners)))
            .filter(|mesh| !mesh.triangles.is_empty())
            .collect();
        let peak = meshes
            .iter()
            .flat_map(|mesh| mesh.triangles.iter().flatten())
            .fold(0.0, |peak: f32, vertex| peak.max(vertex.position.y));
        Self {
            area,
            source: source.clone(),
            meshes: TileMeshes { meshes, peak },
        }
    }

    // Report whether a longitude/latitude lies on the drawn piece.
    fn contains(&self, point: [f64; 2]) -> bool {
        let [west, south, east, north] = self.area.bounds();
        (west..=east).contains(&point[0]) && (south..=north).contains(&point[1])
    }
}

struct Projection {
    scale: f64,
}

impl Projection {
    fn world(settings: &config::Config) -> Self {
        let map = &settings.layout.map;
        Self {
            scale: (map.width / 360.0).min(map.depth / 180.0),
        }
    }

    fn project(&self, latitude: f64, longitude: f64) -> Vec3 {
        Vec3::new(
            (longitude * self.scale) as f32,
            0.0,
            -(latitude * self.scale) as f32,
        )
    }

    // World units per meter, matching the map's north/south scale.
    fn elevation_scale(&self) -> f32 {
        (self.scale / METERS_PER_DEGREE) as f32
    }

    // Lift water just enough for depth testing, in proportion to the tile's drawn size.
    fn water_offset(&self, id: TileInfo) -> f32 {
        let [west, _, east, _] = id.bounds();
        ((east - west) * self.scale) as f32 * WATER_OFFSET_RATIO
    }
}

// Sample the drawn surface at a longitude/latitude; sea level where no tile is drawn.
fn ground_height(map: &[TileData], config: &Config<'_>, point: [f64; 2]) -> f64 {
    // Only the cut piece of a gap's source is drawn.
    let gaps = config.gaps.iter().filter(|gap| gap.contains(point));
    map.iter()
        .chain(gaps.map(|gap| &gap.source))
        .find_map(|tile| tile.terrain.height(point))
        .unwrap_or(0.0)
}

// Draw meridians and parallels over the whole world, so it keeps its shape before tiles load.
fn grid(items: &mut Vec<Item>, projection: &Projection, settings: &config::Config) {
    // Stay above the highest summit, so terrain never hides a line.
    let height = Vec3::Y * (EARTH_ELEVATION_M[1] as f32 * projection.elevation_scale());
    let style = &settings.layout.map.grid;
    let [red, green, blue, _] = settings.theme.colors.muted.linear;
    let mut line = |ends: [(i32, i32); 2]| {
        let [start, end] = ends.map(|(latitude, longitude)| {
            projection.project(f64::from(latitude), f64::from(longitude)) + height
        });
        items.push(Item::Tube(Tube {
            start,
            end,
            lifts: [0.0; 2],
            radius: GRID_WIDTH_PX * 0.5,
            color: [red, green, blue, style.opacity],
        }));
    };
    for longitude in (-180..=180).step_by(style.step_degrees) {
        line([(-90, longitude), (90, longitude)]);
    }
    for latitude in (-90..=90).step_by(style.step_degrees) {
        line([(latitude, -180), (latitude, 180)]);
    }
}

// Outline a tile and print its ID inside the northwest corner, e.g. "2/1/1".
fn outline_tile(
    items: &mut Vec<Item>,
    id: TileInfo,
    projection: &Projection,
    height: Vec3,
    config: &Config<'_>,
) {
    let settings = config.settings;
    let opacity = &settings.theme.opacity;
    let [red, green, blue, _] = settings.theme.colors.debug.linear;
    let [west, south, east, north] = id.bounds();
    let corners = [(north, west), (north, east), (south, east), (south, west)]
        .map(|(latitude, longitude)| projection.project(latitude, longitude) + height);
    for index in 0..corners.len() {
        items.push(Item::Tube(Tube {
            start: corners[index],
            end: corners[(index + 1) % corners.len()],
            lifts: [0.0; 2],
            radius: settings.layout.line_width * 0.5,
            color: [red, green, blue, opacity.tile_outlines],
        }));
    }

    // Without a background pane, the label never intercepts clicks.
    text(
        items,
        &format!("{}/{}/{}", id.zoom, id.x, id.y),
        Transform {
            space: Space::Overlay,
            offset: Vec2::new(TILE_LABEL_INSET_PX, -TILE_LABEL_INSET_PX),
            translation: corners[0],
            rotation: Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2),
            scale: Vec3::splat(settings.layout.text.scale),
        },
        None,
        config,
        [red, green, blue, opacity.tile_ids],
        None,
    );
}

// Zooms of the drawn tiles.
pub(crate) const MIN_ZOOM: u8 = 1;
// Place coordinates are accurate to about 1 km; finer tiles would add nothing.
pub(crate) const MAX_ZOOM: u8 = 10;
const GRID_WIDTH_PX: f32 = 1.0;
const CITY_DOT_RADIUS_PX: f32 = 2.0;
const TILE_LABEL_INSET_PX: f32 = 4.0;
const MIN_TIME_SPAN: f64 = 1.0;
const METERS_PER_DEGREE: f64 = 111_195.0;
// Near plane as a share of the camera distance.
const NEAR_RATIO: f32 = 0.05;
const LAND_OFFSET: f32 = 0.0;
// Share of a tile's width, e.g. about 20 m at zoom 10.
const WATER_OFFSET_RATIO: f32 = 0.0005;
// From the deepest trench to the highest summit, with a margin.
const EARTH_ELEVATION_M: [f64; 2] = [-11_500.0, 9_000.0];
const LAND_TINT_START_M: f32 = 500.0;
const LAND_TINT_END_M: f32 = 4000.0;
const LAYOUT_STEPS: usize = 32;

fn timeline_positions(entries: &[Entry], width: f32, style: &config::Timeline) -> Vec<f32> {
    let Some(first) = entries.first() else {
        return Vec::new();
    };
    let span = entries.last().unwrap().time - first.time;
    let mut scale = if span > 0.0 { width as f64 / span } else { 0.0 };

    // Preserve proportional time gaps; clamp only crowded gaps to the minimum.
    // When they cannot fit, retain that scale and let the timeline scroll.
    if entries.len().saturating_sub(1) as f32 * style.min_gap <= width {
        let mut low = 0.0;
        let mut high = scale;
        for _ in 0..LAYOUT_STEPS {
            scale = (low + high) * 0.5;
            let length: f64 = entries
                .windows(2)
                .map(|pair| ((pair[1].time - pair[0].time) * scale).max(style.min_gap as f64))
                .sum();
            if length > width as f64 {
                high = scale;
            } else {
                low = scale;
            }
        }
        scale = low;
    }
    let mut positions = vec![0.0];
    let mut x = 0.0;
    for pair in entries.windows(2) {
        x += ((pair[1].time - pair[0].time) * scale).max(style.min_gap as f64);
        positions.push(x as f32);
    }
    positions
}

fn tube(
    items: &mut Vec<Item>,
    [start, end]: [Vec3; 2],
    lifts: [f32; 2],
    color: [f32; 4],
    settings: &config::Config,
) {
    if start.distance_squared(end) <= f32::EPSILON * f32::EPSILON {
        return;
    }

    // Share the pixel thickness between event connections and vertical stems.
    items.push(Item::Tube(Tube {
        start,
        end,
        lifts,
        radius: settings.layout.line_width * 0.5,
        color: [
            color[0],
            color[1],
            color[2],
            color[3] * settings.theme.opacity.tubes,
        ],
    }));
}

fn text(
    items: &mut Vec<Item>,
    content: &str,
    transform: Transform,
    width: Option<f32>,
    config: &Config<'_>,
    color: [f32; 4],
    background: Option<[f32; 4]>,
) {
    items.push(Item::Text(Text {
        transform,
        spec: TextSpec {
            content: content.into(),
            font: config.font,
            size: config.settings.layout.text.size,
            max_width: width.map(|width| width / config.settings.layout.text.scale),
        },
        color,
        background,
        label: None,
        layout: None,
    }));
}

// Write a map label flat on the ground, at a constant size on screen.
fn floor_text(
    content: &str,
    point: Vec3,
    label: MapLabel,
    config: &Config<'_>,
    color: [f32; 4],
) -> Text {
    let style = &config.settings.layout.text;
    Text {
        transform: Transform {
            space: Space::Overlay,
            offset: Vec2::ZERO,
            translation: point,
            rotation: Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2),
            scale: Vec3::splat(style.scale),
        },
        spec: TextSpec {
            content: content.into(),
            font: config.font,
            size: style.size,
            max_width: None,
        },
        color,
        background: None,
        label: Some(label),
        layout: None,
    }
}

#[cfg(test)]
mod tests {
    use {
        super::*,
        crate::{
            composer::Place,
            geography::{Label, fixture},
            tiles::{Mesh, Terrain},
        },
    };

    #[test]
    fn terrain_keeps_shaded_colors() {
        let mut settings = config::fixture(config::Kind::Dark);
        // The expected colors were captured with these values, whatever the map uses now.
        settings.layout.map.terrain = config::Terrain {
            slope_exaggeration: config::SlopeExaggeration {
                min_zoom: 57.186,
                max_zoom: 57.186,
            },
            light: [-1.0, 1.0, 2.0],
            ambient: 0.65,
        };
        // Slopes facing away from and toward the light, with 3,000 m of relief per degree.
        let tile = fixture(
            &[
                [[0.0, 0.0, 0.0], [1.0, 0.0, 3000.0], [0.0, 1.0, 0.0]],
                [[0.0, 0.0, 3000.0], [1.0, 0.0, 0.0], [0.0, 1.0, 3000.0]],
            ],
            &[],
        );
        let meshes = TileMeshes::build(&tile, &settings).meshes;
        let colors: Vec<_> = meshes[0]
            .triangles
            .iter()
            .map(|face| face[0].color)
            .collect();
        for (color, expected) in colors.iter().zip([
            [0.0550678, 0.1255063, 0.0651067, 1.0],
            [0.1982948, 0.1451337, 0.1069241, 1.0],
        ]) {
            for (channel, expected) in color.iter().zip(expected) {
                assert!((channel - expected).abs() < 1e-6);
            }
        }

        // One degree of latitude spans about 111 km, horizontally and vertically.
        let face = meshes[0].triangles[0].map(|vertex| vertex.position);
        let rise = face[1].y - face[0].y;
        let degree = face[0].distance(Vec3::new(face[2].x, face[0].y, face[2].z));
        assert!((rise / degree - 3.0 / 111.195).abs() < 1e-4);
    }

    #[test]
    fn zoom_sets_exaggeration() {
        let mut settings = config::fixture(config::Kind::Dark);
        // A slope facing away from the light, darker the more it is exaggerated.
        let mut tile = fixture(
            &[[[0.0, 0.0, 0.0], [1.0, 0.0, -1000.0], [0.0, 1.0, 1000.0]]],
            &[],
        );
        let mut green = |zoom, min_zoom, max_zoom| {
            tile.id.zoom = zoom;
            settings.layout.map.terrain.slope_exaggeration =
                config::SlopeExaggeration { min_zoom, max_zoom };
            TileMeshes::build(&tile, &settings).meshes[0].triangles[0][0].color[1]
        };

        // From 28 at zoom 1 to 10 at zoom 10, each zoom takes off 2.
        for (zoom, expected) in [(MIN_ZOOM, 28.0), (4, 22.0), (MAX_ZOOM, 10.0)] {
            let difference = green(zoom, 28.0, 10.0) - green(zoom, expected, expected);
            assert!(difference.abs() < 1e-6, "zoom {zoom}");
        }
        assert!(green(MIN_ZOOM, 28.0, 10.0) < green(MAX_ZOOM, 28.0, 10.0));
    }

    #[test]
    fn light_sets_bright_side() {
        let mut settings = config::fixture(config::Kind::Dark);
        // Slopes facing northwest and southeast, meeting at sea level.
        let tile = fixture(
            &[
                [[0.0, 0.0, 0.0], [1.0, 0.0, 1000.0], [0.0, 1.0, -1000.0]],
                [[0.0, 0.0, 0.0], [1.0, 0.0, -1000.0], [0.0, 1.0, 1000.0]],
            ],
            &[],
        );
        for (light, bright, dark) in [([-1.0, 1.0, 2.0], 0, 1), ([1.0, -1.0, 2.0], 1, 0)] {
            settings.layout.map.terrain.light = light;
            let meshes = TileMeshes::build(&tile, &settings).meshes;
            let green = |face: usize| meshes[0].triangles[face][0].color[1];
            assert!(green(bright) > green(dark));
        }
    }

    #[test]
    fn terrain_shades_smoothly() {
        let settings = config::fixture(config::Kind::Dark);
        // A ridge whose two slopes meet along the edge from [0, 0] to [0, 1].
        let mut tile = fixture(&[], &[]);
        tile.terrain = Rc::new(Terrain::fixture(Mesh {
            vertices: vec![
                [0.0, 0.0, 400.0],
                [0.0, 1.0, 400.0],
                [-1.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
            ],
            indices: vec![[0, 1, 2], [0, 3, 1]],
        }));
        let meshes = TileMeshes::build(&tile, &settings).meshes;
        let [west, east] = [0, 1].map(|face| meshes[0].triangles[face].map(|v| v.color));

        // Faces share the colors of shared vertices and blend toward their own.
        assert_eq!([west[0], west[1]], [east[0], east[2]]);
        assert_ne!(west[2], west[0]);
    }

    #[test]
    fn event_places_outrank_names() {
        let settings = config::fixture(config::Kind::Dark);
        let place = |id: &str, longitude| Place {
            id: id.into(),
            label: id.into(),
            latitude: 40.0,
            longitude,
            emphasis: Emphasis::Normal,
        };
        let [rare, frequent] = [place("Rare", 10.0), place("Frequent", 11.0)];
        let composition = Composition {
            title: String::new(),
            strand: [&rare, &frequent, &frequent]
                .into_iter()
                .enumerate()
                .map(|(index, place)| Entry {
                    id: index.to_string(),
                    label: String::new(),
                    date: String::new(),
                    time: index as f64,
                    place: Some(place.clone()),
                    emphasis: Emphasis::Normal,
                })
                .collect(),
            places: vec![rare, frequent],
        };
        let mut tile = fixture(
            &[[[-180.0, -90.0, 0.0], [180.0, -90.0, 0.0], [0.0, 270.0, 0.0]]],
            &[],
        );
        tile.id = TileInfo {
            zoom: 1,
            x: 1,
            y: 0,
        };
        tile.labels = [("City", 20.0), ("Elsewhere", 100.0)]
            .map(|(name, longitude)| Label {
                name: name.into(),
                kind: LabelKind::Place,
                rank: 1,
                position: [longitude, 40.0, 0.0],
            })
            .into();

        // Only the western half of the tile is drawn, so "Elsewhere" is not.
        let area = TileInfo {
            zoom: 2,
            x: 2,
            y: 1,
        };
        let gap = Gap::build(&mut MeshCache::new(), area, &tile, &settings);
        let output = build(
            &mut MeshCache::new(),
            &composition,
            Some(&[]),
            &Config {
                settings: &settings,
                font: FontId(0),
                viewport: Vec2::new(800.0, 600.0),
                timeline_offset: 0.0,
                debug: Debug::Hidden,
                gaps: &[gap],
            },
        )
        .unwrap();
        let mut names: Vec<_> = output
            .scene
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Text(text) => Some((text.label?.rank, text.spec.content.as_str())),
                _ => None,
            })
            .collect();
        names.sort();
        let names: Vec<_> = names.into_iter().map(|(_, name)| name).collect();
        assert_eq!(names, ["Frequent", "Rare", "City"]);
    }

    #[test]
    fn only_cities_have_dots() {
        let settings = config::fixture(config::Kind::Dark);
        let composition = Composition {
            title: String::new(),
            strand: Vec::new(),
            places: Vec::new(),
        };
        let mut tile = fixture(
            &[[[-180.0, -90.0, 0.0], [180.0, -90.0, 0.0], [0.0, 270.0, 0.0]]],
            &[],
        );
        tile.labels = [("City", LabelKind::Place), ("Sea", LabelKind::Water)]
            .map(|(name, kind)| Label {
                name: name.into(),
                kind,
                rank: 1,
                position: [20.0, 40.0, 0.0],
            })
            .into();
        let output = build(
            &mut MeshCache::new(),
            &composition,
            Some(&[tile]),
            &Config {
                settings: &settings,
                font: FontId(0),
                viewport: Vec2::new(800.0, 600.0),
                timeline_offset: 0.0,
                debug: Debug::Hidden,
                gaps: &[],
            },
        )
        .unwrap();
        let labels: Vec<_> = output
            .scene
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Text(text) => Some((text, text.label?)),
                _ => None,
            })
            .collect();
        let [(city, city_label), (sea, sea_label)] = labels[..] else {
            panic!("expected two names")
        };

        // The dot marks the city itself; its name starts beyond the dot's edge.
        let dot = city_label.dot.unwrap();
        assert_eq!(dot.transform.translation, city.transform.translation);
        assert_eq!(dot.transform.offset, Vec2::ZERO);
        assert!(city_label.anchor == Anchor::Left);
        assert!(city.transform.offset.x > dot.radius);

        assert!(sea_label.dot.is_none());
        assert!(sea_label.anchor == Anchor::Center);
        assert_eq!(sea.transform.offset, Vec2::ZERO);
    }

    #[test]
    fn grid_covers_world_without_tiles() {
        let mut settings = config::fixture(config::Kind::Dark);
        settings.layout.map.grid.step_degrees = 30;
        let composition = Composition {
            title: String::new(),
            strand: Vec::new(),
            places: Vec::new(),
        };
        let output = build(
            &mut MeshCache::new(),
            &composition,
            Some(&[]),
            &Config {
                settings: &settings,
                font: FontId(0),
                viewport: Vec2::new(800.0, 600.0),
                timeline_offset: 0.0,
                debug: Debug::Hidden,
                gaps: &[],
            },
        )
        .unwrap();
        let lines: Vec<_> = output
            .scene
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Tube(tube) => Some(tube),
                _ => None,
            })
            .collect();

        // 13 meridians and 7 parallels, all above Everest.
        assert_eq!(lines.len(), 20);
        let projection = Projection::world(&settings);
        let summit = 8849.0 * projection.elevation_scale();
        let corner = projection.project(90.0, 180.0);
        for line in &lines {
            assert!(line.start.y > summit && line.end.y == line.start.y);
            let size = (line.end - line.start).abs();
            assert!(size.x == corner.x * 2.0 || size.z == -corner.z * 2.0);
        }
        // The equator and the prime meridian cross at the origin.
        assert!(lines.iter().any(|l| l.start.x == 0.0 && l.end.x == 0.0));
        assert!(lines.iter().any(|l| l.start.z == 0.0 && l.end.z == 0.0));
    }

    #[test]
    fn debug_outlines_tiles() {
        let settings = config::fixture(config::Kind::Dark);
        let composition = Composition {
            title: String::new(),
            strand: Vec::new(),
            places: Vec::new(),
        };
        // Terrain peaks at 1,000 m; the outline must clear it.
        let mut tile = fixture(
            &[[[-1.0, 0.0, 0.0], [0.0, 0.0, 1000.0], [0.0, 1.0, 0.0]]],
            &[],
        );
        tile.id = TileInfo {
            zoom: 2,
            x: 1,
            y: 1,
        };
        let map = [tile];
        let build_scene = |debug| {
            build(
                &mut MeshCache::new(),
                &composition,
                Some(&map),
                &Config {
                    settings: &settings,
                    font: FontId(0),
                    viewport: Vec2::new(800.0, 600.0),
                    timeline_offset: 0.0,
                    debug,
                    gaps: &[],
                },
            )
            .unwrap()
        };
        let hidden = build_scene(Debug::Hidden);
        let shown = build_scene(Debug::Shown);

        // Four edges and one label follow the ordinary items, keeping bindings valid.
        let extra = &shown.scene.items[hidden.scene.items.len()..];
        assert_eq!(extra.len(), 5);
        let peak = 1000.0 * Projection::world(&settings).elevation_scale() + LAND_OFFSET;
        for index in 0..4 {
            let (Item::Tube(edge), Item::Tube(next)) = (&extra[index], &extra[(index + 1) % 4])
            else {
                panic!("expected outline edges")
            };
            assert_eq!(edge.end, next.start);
            assert!(edge.start.y > peak);
            assert_eq!(edge.color[3], settings.theme.opacity.tile_outlines);
        }
        let (Item::Tube(north), Item::Text(label)) = (&extra[0], &extra[4]) else {
            panic!("expected a tile label")
        };
        assert_eq!(label.spec.content, "2/1/1");
        assert_eq!(label.color[3], settings.theme.opacity.tile_ids);
        assert_eq!(label.transform.translation, north.start);
        assert!(north.start.x < north.end.x);
        assert!(label.background.is_none());
    }

    #[test]
    fn terrain_uses_vertex_colors() {
        for kind in [config::Kind::Light, config::Kind::Dark] {
            let mut settings = config::fixture(kind);
            let terrain = &mut settings.layout.map.terrain;
            let ambient = std::mem::replace(&mut terrain.ambient, 1.0);
            let land = settings.theme.colors.land.linear;
            let foothill = settings.theme.colors.foothill.linear;
            let highland = settings.theme.colors.highland.linear;
            let peak = settings.theme.colors.peak.linear;
            let lower_midpoint =
                (glam::Vec4::from_array(land) + glam::Vec4::from_array(foothill)) * 0.5;
            let midpoint =
                (glam::Vec4::from_array(foothill) + glam::Vec4::from_array(highland)) * 0.5;
            let upper_midpoint =
                (glam::Vec4::from_array(highland) + glam::Vec4::from_array(peak)) * 0.5;
            let composition = Composition {
                title: String::new(),
                strand: Vec::new(),
                places: Vec::new(),
            };
            let map = [fixture(
                &[
                    [
                        [-1.0, 0.0, -100.0],
                        [0.0, 0.0, 500.0],
                        [0.0, 1.0, 500.0 + 3500.0 / 6.0],
                    ],
                    [
                        [-1.0, 0.0, 500.0 + 3500.0 / 3.0],
                        [0.0, 0.0, 2250.0],
                        [0.0, 1.0, 500.0 + 7000.0 / 3.0],
                    ],
                    [
                        [-1.0, 0.0, 4000.0 - 3500.0 / 6.0],
                        [0.0, 0.0, 4000.0],
                        [0.0, 1.0, 6000.0],
                    ],
                ],
                &[[[-1.0, 0.0, 4000.0], [0.0, 0.0, 4000.0], [0.0, 1.0, 4000.0]]],
            )];
            let build_scene = |settings: &config::Config| {
                build(
                    &mut MeshCache::new(),
                    &composition,
                    Some(&map),
                    &Config {
                        settings,
                        font: FontId(0),
                        viewport: Vec2::new(800.0, 600.0),
                        timeline_offset: 0.0,
                        debug: Debug::Hidden,
                        gaps: &[],
                    },
                )
                .unwrap()
            };
            let unlit = build_scene(&settings);
            let fills: Vec<_> = unlit
                .scene
                .items
                .iter()
                .filter_map(|item| {
                    if let Item::Mesh(mesh) = item {
                        Some(mesh)
                    } else {
                        None
                    }
                })
                .collect();
            assert_eq!(fills.len(), 2);
            assert_eq!(fills[0].triangles.len(), 3);
            for (vertex, expected) in fills[0].triangles.iter().flatten().zip([
                land,
                land,
                lower_midpoint.to_array(),
                foothill,
                midpoint.to_array(),
                highland,
                upper_midpoint.to_array(),
                peak,
                peak,
            ]) {
                assert!(
                    glam::Vec4::from_array(vertex.color)
                        .abs_diff_eq(glam::Vec4::from_array(expected), 0.000001)
                );
            }
            assert!(
                fills[1]
                    .triangles
                    .iter()
                    .flatten()
                    .all(|vertex| vertex.color == settings.theme.colors.water.linear)
            );

            settings.layout.map.terrain.ambient = ambient;
            let lit = build_scene(&settings);
            let lit_fills: Vec<_> = lit
                .scene
                .items
                .iter()
                .filter_map(|item| {
                    if let Item::Mesh(mesh) = item {
                        Some(mesh)
                    } else {
                        None
                    }
                })
                .collect();
            assert_eq!(lit_fills.len(), 2);
            assert_eq!(lit_fills[0].triangles.len(), 3);
            assert_eq!(lit_fills[1].triangles, fills[1].triangles);
            for (lit, unlit) in lit_fills[0]
                .triangles
                .iter()
                .flatten()
                .zip(fills[0].triangles.iter().flatten())
            {
                assert_eq!(lit.position, unlit.position);
                assert_eq!(lit.color[3], unlit.color[3]);
            }
            assert_ne!(lit_fills[0].triangles[0][0].color, land);
        }
    }

    #[test]
    fn map_layers_align() {
        let mut settings = config::fixture(config::Kind::Dark);
        // Leave land unlit, to tell the layers apart by their exact colors.
        settings.layout.map.terrain.ambient = 1.0;
        let colors = &settings.theme.colors;

        let viewport = Vec2::new(800.0, 600.0);
        let output = build(
            &mut MeshCache::new(),
            &Composition {
                title: String::new(),
                strand: Vec::new(),
                places: Vec::new(),
            },
            Some(&[fixture(
                &[[[-1.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 1.0, 0.0]]],
                &[[[-1.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 1.0, 0.0]]],
            )]),
            &Config {
                settings: &settings,
                font: FontId(0),
                viewport,
                timeline_offset: 0.0,
                debug: Debug::Hidden,
                gaps: &[],
            },
        )
        .unwrap();
        let fills: Vec<_> = output
            .scene
            .items
            .iter()
            .enumerate()
            .filter_map(|(index, item)| {
                let Item::Mesh(mesh) = item else { return None };
                assert!(!output.bindings.contains_key(&index));
                Some(mesh)
            })
            .collect();
        assert_eq!(fills.len(), 2);
        for (fill, (height, color)) in fills.iter().zip([
            (LAND_OFFSET, colors.land.linear),
            (
                // The fixture is the world tile.
                settings.layout.map.width as f32 * WATER_OFFSET_RATIO,
                colors.water.linear,
            ),
        ]) {
            assert!(
                fill.triangles
                    .iter()
                    .flatten()
                    .all(|vertex| vertex.color == color)
            );
            assert_eq!(
                fill.triangles
                    .iter()
                    .map(|triangle| triangle.map(|vertex| vertex.position))
                    .collect::<Vec<_>>(),
                [[
                    Vec3::new(
                        -(settings.layout.map.width / 360.0).min(settings.layout.map.depth / 180.0)
                            as f32,
                        height,
                        0.0
                    ),
                    Vec3::new(0.0, height, 0.0),
                    Vec3::new(
                        0.0,
                        height,
                        -(settings.layout.map.width / 360.0).min(settings.layout.map.depth / 180.0)
                            as f32
                    ),
                ]]
            );
        }
    }

    #[test]
    fn timeline_preserves_time_and_gap() {
        let settings = config::fixture(config::Kind::Dark);
        let layout = &settings.layout;

        let entries: Vec<_> = [0.0, 0.0, 0.01, 1.0, 10.0, 40.0]
            .into_iter()
            .map(|time| Entry {
                id: time.to_string(),
                label: "Event".into(),
                date: time.to_string(),
                time,
                place: None,
                emphasis: Emphasis::Normal,
            })
            .collect();
        for width in [1000.0, 200.0, 64.0] {
            let positions = timeline_positions(&entries, width, &layout.timeline);
            let gaps: Vec<_> = positions.windows(2).map(|pair| pair[1] - pair[0]).collect();
            assert_eq!(positions.len(), entries.len());
            assert!(
                gaps.iter()
                    .all(|gap| *gap >= layout.timeline.min_gap - 0.001)
            );
            assert!((gaps[0] - layout.timeline.min_gap).abs() < 0.001);
            if width >= 200.0 {
                assert!((positions.last().unwrap() - width).abs() < 0.001);
                assert!((gaps[4] / gaps[3] - 30.0 / 9.0).abs() < 0.001);
            } else {
                assert!(*positions.last().unwrap() > width);
                assert!(gaps[4] > gaps[3]);
            }
        }
        assert!(timeline_positions(&[], 100.0, &layout.timeline).is_empty());
        assert_eq!(
            timeline_positions(&entries[..1], 100.0, &layout.timeline),
            [0.0]
        );
        assert_eq!(
            timeline_positions(&entries[..2], 100.0, &layout.timeline),
            [0.0, layout.timeline.min_gap]
        );
    }

    #[test]
    fn time_separates_same_place() {
        let settings = config::fixture(config::Kind::Dark);
        let layout = &settings.layout;
        let colors = &settings.theme.colors;
        let opacity = &settings.theme.opacity;

        const ELEVATION_M: f64 = 1_000.0;

        let place = Place {
            id: "bern".into(),
            label: "Bern".into(),
            latitude: 46.95,
            longitude: 7.45,
            emphasis: Emphasis::Normal,
        };
        let mut composition = Composition {
            title: "Example".into(),
            strand: [1900.0, 1901.0, 1905.0]
                .into_iter()
                .map(|time| Entry {
                    id: time.to_string(),
                    label: "An event".into(),
                    date: time.to_string(),
                    time,
                    place: Some(place.clone()),
                    emphasis: Emphasis::Normal,
                })
                .collect(),
            places: vec![place],
        };
        let map = vec![fixture(
            &[[
                [6.0, 46.0, ELEVATION_M],
                [9.0, 46.0, ELEVATION_M],
                [7.5, 49.0, ELEVATION_M],
            ]],
            &[],
        )];
        let output = build(
            &mut MeshCache::new(),
            &composition,
            Some(&map),
            &Config {
                settings: &settings,
                font: FontId(0),
                viewport: Vec2::new(800.0, 500.0),
                timeline_offset: 0.0,
                debug: Debug::Hidden,
                gaps: &[],
            },
        )
        .unwrap();
        let points: Vec<_> = composition
            .strand
            .iter()
            .map(|entry| {
                let index = output
                    .bindings
                    .iter()
                    .filter_map(|(index, target)| match target {
                        Target::Entry(id) if id == &entry.id => Some(*index),
                        _ => None,
                    })
                    .min()
                    .unwrap();
                let Item::Sphere(sphere) = &output.scene.items[index] else {
                    panic!("expected event marker")
                };
                assert!(sphere.center.is_finite());
                sphere.center
            })
            .collect();
        assert_eq!(points[0].x, points[2].x);
        assert_eq!(points[0].z, points[2].z);
        assert!(points[0].y > 0.0 && points[1].y > points[0].y);
        assert!(((points[2].y - points[1].y) / (points[1].y - points[0].y) - 4.0).abs() < 0.001);
        let segments: Vec<_> = output
            .scene
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Tube(tube) if tube.color[..3] == colors.accent.linear[..3] => Some(tube),
                _ => None,
            })
            .collect();
        assert_eq!(segments.len(), points.len() - 1);
        for (segment, pair) in segments.iter().zip(points.windows(2)) {
            assert!(segment.start.abs_diff_eq(pair[0], 0.001));
            assert!(segment.end.abs_diff_eq(pair[1], 0.001));
            assert_eq!(segment.radius, layout.line_width * 0.5);
            assert_eq!(segment.color[3], opacity.tubes);
        }

        let stems: Vec<_> = output
            .scene
            .items
            .iter()
            .enumerate()
            .filter_map(|(index, item)| {
                let Item::Tube(tube) = item else { return None };
                assert!(!output.bindings.contains_key(&index));
                (tube.color[..3] == colors.stem.linear[..3]).then_some(tube)
            })
            .collect();
        assert_eq!(stems.len(), points.len());
        for (stem, point) in stems.iter().zip(&points) {
            assert_eq!(
                stem.start,
                Vec3::new(
                    point.x,
                    ELEVATION_M as f32 * Projection::world(&settings).elevation_scale(),
                    point.z
                )
            );
            assert_eq!(stem.end, *point);
            assert_eq!(stem.color[3], opacity.tubes);
        }

        composition.strand[1].place = None;
        let output = build(
            &mut MeshCache::new(),
            &composition,
            Some(&map),
            &Config {
                settings: &settings,
                font: FontId(0),
                viewport: Vec2::new(800.0, 500.0),
                timeline_offset: 0.0,
                debug: Debug::Hidden,
                gaps: &[],
            },
        )
        .unwrap();
        let segments: Vec<_> = output
            .scene
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Tube(tube) if tube.color[..3] == colors.accent.linear[..3] => Some(tube),
                _ => None,
            })
            .collect();
        assert_eq!(segments.len(), 1);
        let segment = segments[0];
        assert!(segment.start.abs_diff_eq(points[0], 0.001));
        assert!(segment.end.abs_diff_eq(points[2], 0.001));

        // Before any tile loads, events stand at sea level.
        let output = build(
            &mut MeshCache::new(),
            &composition,
            Some(&[]),
            &Config {
                settings: &settings,
                font: FontId(0),
                viewport: Vec2::new(800.0, 500.0),
                timeline_offset: 0.0,
                debug: Debug::Hidden,
                gaps: &[],
            },
        )
        .unwrap();
        let mut stems = output.scene.items.iter().filter_map(|item| match item {
            Item::Tube(tube) if tube.color[..3] == colors.stem.linear[..3] => Some(tube),
            _ => None,
        });
        assert!(stems.next().is_some_and(|stem| stem.start.y == 0.0));
        assert!(stems.all(|stem| stem.start.y == 0.0));
    }

    #[test]
    fn selected_unknown_stays_on_hud() {
        let settings = config::fixture(config::Kind::Dark);

        let composition = Composition {
            title: "Example".into(),
            places: Vec::new(),
            strand: vec![Entry {
                id: "unknown".into(),
                label: "An event".into(),
                date: "1905".into(),
                time: 1905.0,
                place: None,
                emphasis: Emphasis::Selected,
            }],
        };
        let output = build(
            &mut MeshCache::new(),
            &composition,
            None,
            &Config {
                settings: &settings,
                font: FontId(0),
                viewport: Vec2::new(800.0, 500.0),
                timeline_offset: 0.0,
                debug: Debug::Hidden,
                gaps: &[],
            },
        )
        .unwrap();
        assert!(output.scene.items.iter().any(|item| matches!(item,
            Item::Text(text) if text.spec.content == "1905 · An event · place unknown")));
        for item in &output.scene.items {
            let Item::Text(text) = item else {
                continue;
            };
            assert_eq!(text.transform.space, Space::Hud);
            assert!(
                text.transform.rotation == Quat::IDENTITY
                    || text.transform.rotation
                        == Quat::from_rotation_z(std::f32::consts::FRAC_PI_4)
            );
            assert_eq!(text.transform.scale, Vec3::ONE);
        }
        assert!(
            output
                .bindings
                .values()
                .all(|target| matches!(target, Target::Entry(id) if id == "unknown"))
        );
    }
}
