#[cfg(target_arch = "wasm32")]
mod browser;
mod cache;
mod elevation;
mod mesh;
mod vector;

#[cfg(test)]
mod tests;

use {
    cache::Cache,
    elevation::Grid,
    futures_util::future::join_all,
    serde::Deserialize,
    std::{
        collections::{BTreeSet, HashMap},
        f64::consts::PI,
        rc::Rc,
    },
    thiserror::Error,
};

pub(crate) use mesh::{Mesh, Terrain};

pub(crate) struct TileSource {
    config: Config,
    metadata: Option<Metadata>,
    tiles: Cache<TileInfo, TileData>,
    elevations: Cache<TileInfo, Grid>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) struct TileInfo {
    pub(crate) zoom: u8,
    pub(crate) x: u32,
    pub(crate) y: u32,
}

#[derive(Debug)]
pub(crate) struct TileData {
    pub(crate) terrain: Rc<Terrain>,
    pub(crate) layers: Vec<Layer>,
}

#[derive(Debug)]
pub(crate) struct Layer<V = [f64; 3]> {
    pub(crate) name: String,
    pub(crate) features: Vec<Feature<V>>,
}

#[derive(Debug)]
pub(crate) struct Feature<V = [f64; 3]> {
    pub(crate) class: Option<String>,
    pub(crate) subclass: Option<String>,
    // English, or else the local name in Latin script.
    pub(crate) name: Option<String>,
    // Importance of a place; 1 is highest.
    pub(crate) rank: Option<u32>,
    pub(crate) geometry: Geometry<V>,
    pub(crate) fill: Option<Rc<Mesh>>,
}

#[derive(Debug)]
pub(crate) enum Geometry<V = [f64; 3]> {
    Points(Vec<V>),
    Lines(Vec<Vec<V>>),
    // Each polygon contains an exterior ring followed by its holes.
    Polygons(Vec<Vec<Vec<V>>>),
}

pub(crate) struct Config {
    // Vector layers to decode into geometry; `None` keeps all of them.
    pub(crate) layers: Option<Vec<String>>,
    pub(crate) vector_metadata_url: String,
    pub(crate) elevation_url: String,
    pub(crate) tile_capacity: usize,
    pub(crate) elevation_capacity: usize,
}

#[derive(Debug, Error)]
pub(crate) enum TileError {
    #[error("Invalid tile coordinates or unsupported zoom")]
    InvalidTile,
    #[error("Invalid tile-source configuration")]
    InvalidConfig,
    #[error("Invalid vector-tile metadata")]
    InvalidMetadata,
    #[error("Tile fetch failed: {0}")]
    Fetch(String),
    #[error("Invalid vector tile: {0}")]
    Vector(#[from] mvt_reader::error::ParserError),
    #[error("Invalid vector geometry")]
    InvalidGeometry,
    #[error("Invalid elevation PNG: {0}")]
    Png(#[from] png::DecodingError),
    #[error("Invalid elevation grid")]
    InvalidElevation,
    #[error("Elevation unavailable at a geometry vertex")]
    MissingElevation,
    #[error("Invalid tile message")]
    InvalidMessage,
}

impl TileInfo {
    // Web Mercator edges in degrees: [west, south, east, north].
    pub(crate) fn bounds(self) -> [f64; 4] {
        let width = f64::from(1_u32 << self.zoom);
        let longitude = |x: u32| (f64::from(x) / width - 0.5) * LONGITUDE_SPAN;
        let latitude = |y: u32| {
            (PI * (1.0 - 2.0 * f64::from(y) / width))
                .sinh()
                .atan()
                .to_degrees()
        };
        [
            longitude(self.x),
            latitude(self.y + 1),
            longitude(self.x + 1),
            latitude(self.y),
        ]
    }

    // The tile covering this one at a coarser or equal zoom, e.g. 4/8/5 at zoom 2 → 2/2/1.
    pub(crate) fn ancestor(self, zoom: u8) -> Self {
        let levels = self.zoom - zoom;
        Self {
            zoom,
            x: self.x >> levels,
            y: self.y >> levels,
        }
    }

    // Whether `other` is this tile or covers it at a coarser zoom.
    pub(crate) fn within(self, other: Self) -> bool {
        self.zoom >= other.zoom && self.ancestor(other.zoom) == other
    }

    // Northwest, northeast, southwest, southeast.
    pub(crate) fn children(self) -> [Self; 4] {
        [0, 1, 2, 3].map(|index| Self {
            zoom: self.zoom + 1,
            x: self.x * 2 + index % 2,
            y: self.y * 2 + index / 2,
        })
    }
}

impl TileSource {
    pub(crate) fn new(config: Config) -> Result<Self, TileError> {
        if config.tile_capacity == 0
            || config.elevation_capacity == 0
            || config.vector_metadata_url.is_empty()
            || !["{z}", "{x}", "{y}"]
                .iter()
                .all(|key| config.elevation_url.contains(key))
        {
            return Err(TileError::InvalidConfig);
        }
        Ok(Self {
            tiles: Cache::new(config.tile_capacity),
            elevations: Cache::new(config.elevation_capacity),
            config,
            metadata: None,
        })
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) async fn fetch_tile(&mut self, info: TileInfo) -> Result<Rc<TileData>, TileError> {
        self.fetch_with(info, browser::fetch_bytes).await
    }

    async fn fetch_with(
        &mut self,
        info: TileInfo,
        fetch: impl AsyncFn(&str) -> Result<Vec<u8>, TileError>,
    ) -> Result<Rc<TileData>, TileError> {
        if info.zoom > MAX_ELEVATION_ZOOM
            || info.x >= 1_u32 << info.zoom
            || info.y >= 1_u32 << info.zoom
        {
            return Err(TileError::InvalidTile);
        }
        if let Some(tile) = self.tiles.get(&info) {
            return Ok(tile);
        }

        if self.metadata.is_none() {
            let bytes = fetch(&self.config.vector_metadata_url).await?;
            let metadata: Metadata =
                serde_json::from_slice(&bytes).map_err(|_| TileError::InvalidMetadata)?;
            if metadata.minzoom > metadata.maxzoom
                || metadata.tiles.is_empty()
                || !["{z}", "{x}", "{y}"]
                    .iter()
                    .all(|key| metadata.tiles[0].contains(key))
            {
                return Err(TileError::InvalidMetadata);
            }
            self.metadata = Some(metadata);
        }
        let metadata = self.metadata.as_ref().ok_or(TileError::InvalidMetadata)?;
        if info.zoom < metadata.minzoom || info.zoom > metadata.maxzoom {
            return Err(TileError::InvalidTile);
        }

        let bytes = fetch(&tile_url(&metadata.tiles[0], info)).await?;
        let mut decoded = vector::decode(bytes)?;
        if let Some(names) = &self.config.layers {
            decoded.retain(|decoded| names.contains(&decoded.layer.name));
        }
        let Prepared { layers, required } = prepare(info, decoded)?;
        // Retain cache hits before new downloads can evict this request's grids.
        let mut grids: HashMap<_, _> = required
            .iter()
            .filter_map(|&info| self.elevations.get(&info).map(|grid| (info, grid)))
            .collect();
        // Download missing grids together; waiting for each in turn dominates loading time.
        let missing = required
            .into_iter()
            .filter(|info| !grids.contains_key(info));
        let downloads = join_all(missing.map(async |info| {
            let bytes = fetch(&tile_url(&self.config.elevation_url, info)).await?;
            Ok((info, Rc::new(Grid::decode(&bytes)?)))
        }))
        .await;

        // Cache every success before reporting a failure, so a retry fetches only the rest.
        let mut failure = None;
        for download in downloads {
            match download {
                Ok((info, grid)) => {
                    self.elevations.insert(info, Rc::clone(&grid));
                    grids.insert(info, grid);
                }
                Err(error) => failure = Some(error),
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        let tile = Rc::new(build_tile(info, layers, &grids)?);
        self.tiles.insert(info, Rc::clone(&tile));
        Ok(tile)
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            layers: None,
            vector_metadata_url: "https://tiles.openfreemap.org/planet".into(),
            elevation_url:
                "https://s3.amazonaws.com/elevation-tiles-prod/terrarium/{z}/{x}/{y}.png".into(),
            tile_capacity: DEFAULT_TILE_CAPACITY,
            elevation_capacity: DEFAULT_ELEVATION_CAPACITY,
        }
    }
}

impl<V> Geometry<V> {
    fn map<W>(
        self,
        mut convert: impl FnMut(Vec<V>, Topology) -> Result<Vec<W>, TileError>,
    ) -> Result<Geometry<W>, TileError> {
        Ok(match self {
            Self::Points(points) => Geometry::Points(convert(points, Topology::Points)?),
            Self::Lines(lines) => Geometry::Lines(
                lines
                    .into_iter()
                    .map(|path| convert(path, Topology::Path))
                    .collect::<Result<_, _>>()?,
            ),
            Self::Polygons(polygons) => Geometry::Polygons(
                polygons
                    .into_iter()
                    .map(|rings| {
                        rings
                            .into_iter()
                            .map(|ring| convert(ring, Topology::Ring))
                            .collect::<Result<_, _>>()
                    })
                    .collect::<Result<_, _>>()?,
            ),
        })
    }
}

#[derive(Deserialize)]
struct Metadata {
    tiles: Vec<String>,
    minzoom: u8,
    maxzoom: u8,
}

struct Prepared {
    layers: Vec<Layer<[f64; 2]>>,
    required: BTreeSet<TileInfo>,
}

#[derive(Clone, Copy, PartialEq)]
enum Topology {
    Points,
    Path,
    Ring,
}

const MAX_ELEVATION_ZOOM: u8 = 15;
const DEFAULT_TILE_CAPACITY: usize = 8;
const DEFAULT_ELEVATION_CAPACITY: usize = 32;
const LONGITUDE_SPAN: f64 = 360.0;

fn prepare(info: TileInfo, decoded: Vec<vector::DecodedLayer>) -> Result<Prepared, TileError> {
    let mut required = BTreeSet::new();
    // Every tile needs terrain, including the neighbors used by its border faces.
    let count = i64::from(1_u32 << info.zoom);
    for y in i64::from(info.y) - 1..=i64::from(info.y) + 1 {
        for x in i64::from(info.x) - 1..=i64::from(info.x) + 1 {
            required.insert(TileInfo {
                x: x.rem_euclid(count) as u32,
                y: y.clamp(0, count - 1) as u32,
                ..info
            });
        }
    }
    let mut layers = Vec::with_capacity(decoded.len());
    for decoded in decoded {
        // Use elevation-pixel coordinates so subdivision follows the grid resolution.
        let scale = elevation::TILE_SIZE as f64 / f64::from(decoded.extent);
        let origin = [info.x, info.y].map(|value| f64::from(value) * elevation::TILE_SIZE as f64);
        let mut features = Vec::with_capacity(decoded.layer.features.len());
        for feature in decoded.layer.features {
            let geometry = feature.geometry.map(|points, topology| {
                if points.is_empty()
                    || (topology == Topology::Path && points.len() < 2)
                    || (topology == Topology::Ring
                        && (points.len() < 4 || points.first() != points.last()))
                {
                    return Err(TileError::InvalidGeometry);
                }
                let points: Vec<_> = points
                    .into_iter()
                    .map(|[x, y]| [origin[0] + x * scale, origin[1] + y * scale])
                    .collect();
                let mut output = vec![points[0]];
                for pair in points.windows(2) {
                    let [a, b] = [pair[0], pair[1]];
                    let mut cuts = vec![1.0];
                    if topology != Topology::Points {
                        // Canonical crossings keep buffered outlines aligned across tile seams.
                        for axis in 0..2 {
                            let delta = b[axis] - a[axis];
                            if delta == 0.0 {
                                continue;
                            }
                            for (spacing, offset) in
                                [(1.0, 0.5), (elevation::TILE_SIZE as f64, 0.0)]
                            {
                                let start = (a[axis] - offset) / spacing;
                                let end = (b[axis] - offset) / spacing;
                                for crossing in
                                    start.min(end).floor() as i64 + 1..end.max(start).ceil() as i64
                                {
                                    cuts.push(
                                        (crossing as f64 * spacing + offset - a[axis]) / delta,
                                    );
                                }
                            }
                        }
                        cuts.sort_by(f64::total_cmp);
                        cuts.dedup_by(|a, b| (*a - *b).abs() < f64::EPSILON);
                    }
                    for fraction in cuts {
                        let point = if fraction == 1.0 {
                            b
                        } else {
                            [
                                a[0] + (b[0] - a[0]) * fraction,
                                a[1] + (b[1] - a[1]) * fraction,
                            ]
                        };
                        output.push(point);
                    }
                }
                for point in &output {
                    // Request the four pixel centers Frame::lift samples around each point.
                    // A center's footprint also reads its zero-weight neighbor, e.g. 767.5 reads 768.
                    // Buffered polar geometry uses the edge samples, just as Frame::lift does.
                    let cell = point.map(|value| (value - 0.5).floor() + 0.5);
                    for offset in [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]] {
                        let y = (cell[1] + offset[1])
                            .clamp(0.0, count as f64 * elevation::TILE_SIZE as f64);
                        required.extend(
                            elevation::footprint([cell[0] + offset[0], y], info.zoom)?
                                .pixels
                                .map(|(tile, _)| tile),
                        );
                    }
                }
                Ok(output)
            })?;
            features.push(Feature {
                class: feature.class,
                subclass: feature.subclass,
                name: feature.name,
                rank: feature.rank,
                geometry,
                fill: None,
            });
        }
        layers.push(Layer {
            name: decoded.layer.name,
            features,
        });
    }
    Ok(Prepared { layers, required })
}

fn build_tile(
    info: TileInfo,
    layers: Vec<Layer<[f64; 2]>>,
    grids: &HashMap<TileInfo, Rc<Grid>>,
) -> Result<TileData, TileError> {
    mesh::build(info, layers, |point| {
        elevation::sample(point, info.zoom, grids)
    })
}

fn tile_url(template: &str, info: TileInfo) -> String {
    template
        .replace("{z}", &info.zoom.to_string())
        .replace("{x}", &info.x.to_string())
        .replace("{y}", &info.y.to_string())
}
