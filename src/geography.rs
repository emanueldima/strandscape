use {
    crate::tiles::{Geometry, Layer, Mesh, Terrain, TileInfo},
    std::rc::Rc,
    unicode_normalization::{UnicodeNormalization, char::is_combining_mark},
};

pub(crate) use crate::tiles::TileError;
#[cfg(target_arch = "wasm32")]
pub(crate) use crate::tiles::TileSource;
#[cfg(target_arch = "wasm32")]
use {
    js_sys::{Array, Promise, Uint8Array},
    wasm_bindgen::{JsCast, JsValue},
    wasm_bindgen_futures::JsFuture,
    web_sys::{MessageEvent, Worker},
};

#[derive(Clone)]
pub(crate) struct TileData {
    pub(crate) id: TileInfo,
    pub(crate) terrain: Rc<Terrain>,
    // Lakes, seas, and rivers.
    pub(crate) water: Vec<Rc<Mesh>>,
    // Most important first.
    pub(crate) labels: Rc<[Label]>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Label {
    pub(crate) name: String,
    pub(crate) kind: LabelKind,
    // Lower is more important.
    pub(crate) rank: u32,
    // Longitude, latitude, and ground height in meters.
    pub(crate) position: [f64; 3],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum LabelKind {
    Place,
    Water,
}

// Main-thread handle to the tile worker (web/tile-worker.js).
// Request: [zoom, x, y]. Reply: `encode` bytes, or an error string.
#[cfg(target_arch = "wasm32")]
pub(crate) struct TileLoader {
    worker: Worker,
}

#[cfg(target_arch = "wasm32")]
impl TileLoader {
    pub(crate) fn new(worker: Worker) -> Self {
        Self { worker }
    }

    // `&mut self` keeps one request in flight, so one reply handler suffices.
    pub(crate) async fn load(&mut self, id: TileInfo) -> Result<TileData, TileError> {
        let worker = &self.worker;
        let reply = Promise::new(&mut |resolve, reject| {
            worker.set_onmessage(Some(&resolve));
            worker.set_onerror(Some(&reject));
        });
        let request = Array::of3(&id.zoom.into(), &id.x.into(), &id.y.into());
        let sent = worker.post_message(&request);
        let reply = match sent {
            Ok(()) => JsFuture::from(reply).await,
            Err(error) => Err(error),
        };
        worker.set_onmessage(None);
        worker.set_onerror(None);

        let data = reply
            .map_err(|error| TileError::Fetch(format!("Tile worker: {error:?}")))?
            .unchecked_into::<MessageEvent>()
            .data();
        if let Some(error) = data.as_string() {
            return Err(TileError::Fetch(error));
        }
        let bytes = data
            .dyn_into::<Uint8Array>()
            .map_err(|_: JsValue| TileError::InvalidMessage)?
            .to_vec();
        decode(&bytes)
    }
}

// Worker-side source for `fetch_tile`. Other layers are never drawn and slow to mesh.
#[cfg(target_arch = "wasm32")]
pub(crate) fn tile_source() -> Result<TileSource, TileError> {
    TileSource::new(crate::tiles::Config {
        layers: Some(
            [WATER_LAYER, RIVER_LAYER, PLACE_LAYER, WATER_NAME_LAYER]
                .map(Into::into)
                .into(),
        ),
        tile_capacity: 1,
        ..Default::default()
    })
}

#[cfg(target_arch = "wasm32")]
pub(crate) async fn fetch_tile(
    source: &mut TileSource,
    id: TileInfo,
) -> Result<TileData, TileError> {
    let tile = source.fetch_tile(id).await?;
    let features = |name| {
        tile.layers
            .iter()
            .filter(move |layer| layer.name == name)
            .flat_map(|layer| &layer.features)
    };
    let mut water: Vec<_> = features(WATER_LAYER)
        .filter_map(|feature| feature.fill.clone())
        .collect();

    // Rivers too narrow for an outline come as lines; draw them as ribbons of water.
    let [west, _, east, _] = id.bounds();
    for feature in features(RIVER_LAYER) {
        if let Geometry::Lines(lines) = &feature.geometry {
            let ribbon = tile.terrain.stroke(lines, (east - west) * RIVER_WIDTH);
            water.push(Rc::new(ribbon));
        }
    }
    Ok(TileData {
        id,
        terrain: Rc::clone(&tile.terrain),
        water,
        labels: labels(id, &tile.layers).into(),
    })
}

// Collect the most important cities, towns, seas, and lakes named inside a tile.
fn labels(id: TileInfo, layers: &[Layer]) -> Vec<Label> {
    let [west, south, east, north] = id.bounds();
    let mut labels = Vec::new();
    for layer in layers {
        for feature in &layer.features {
            let (kind, rank) = match (layer.name.as_str(), feature.class.as_deref()) {
                (PLACE_LAYER, Some("city" | "town")) => {
                    (LabelKind::Place, feature.rank.unwrap_or(UNRANKED))
                }
                (WATER_NAME_LAYER, Some("ocean" | "sea")) => (LabelKind::Water, SEA_RANK),
                (WATER_NAME_LAYER, Some("lake")) => (LabelKind::Water, LAKE_RANK),
                _ => continue,
            };
            // Lakes can carry a line to write along; use its middle.
            let position = match &feature.geometry {
                Geometry::Points(points) => points.first(),
                Geometry::Lines(lines) => lines
                    .iter()
                    .max_by_key(|line| line.len())
                    .and_then(|line| line.get(line.len() / 2)),
                Geometry::Polygons(_) => None,
            };
            // Neighbors repeat features near a shared edge.
            let Some(&position) = position.filter(|[longitude, latitude, _]| {
                (west..east).contains(longitude) && (south..north).contains(latitude)
            }) else {
                continue;
            };
            if let Some(name) = feature.name.as_deref().and_then(simplify) {
                labels.push(Label {
                    name,
                    kind,
                    rank,
                    position,
                });
            }
        }
    }
    labels.sort_by_key(|label| label.rank);
    labels.truncate(MAX_LABELS);
    labels
}

// Drop accents that the map font lacks, e.g. "Košice" → "Kosice"; reject other scripts.
fn simplify(name: &str) -> Option<String> {
    let mut output = String::new();
    for letter in name.chars() {
        match letter {
            '\0'..='\u{ff}' | 'Ł' | 'ł' => output.push(letter),
            'Đ' => output.push('D'),
            'đ' => output.push('d'),
            'ı' => output.push('i'),
            'ʻ' | '‘' | '’' => output.push('\''),
            '–' => output.push('-'),
            _ => {
                for part in letter.nfd().filter(|part| !is_combining_mark(*part)) {
                    if !part.is_ascii() {
                        return None;
                    }
                    output.push(part);
                }
            }
        }
    }
    (!output.is_empty()).then_some(output)
}

const PLACE_LAYER: &str = "place";
const WATER_NAME_LAYER: &str = "water_name";
// Enough for a tile's size on screen; preparing every name would stall drawing.
const MAX_LABELS: usize = 15;
// Place ranks run from 1 for world cities to about 30 for small towns.
const SEA_RANK: u32 = 3;
const LAKE_RANK: u32 = 12;
const UNRANKED: u32 = 100;

#[cfg(target_arch = "wasm32")]
const WATER_LAYER: &str = "water";
#[cfg(target_arch = "wasm32")]
const RIVER_LAYER: &str = "waterway";
// Share of a tile's width; tiles are at most 768 CSS pixels wide, so at most 2 pixels.
#[cfg(target_arch = "wasm32")]
const RIVER_WIDTH: f64 = 1.0 / 384.0;

// Pack a tile for transfer between threads: id, terrain, water meshes, then labels.
pub(crate) fn encode(tile: &TileData) -> Vec<u8> {
    let mut output = Vec::new();
    for value in [u32::from(tile.id.zoom), tile.id.x, tile.id.y] {
        output.extend_from_slice(&value.to_ne_bytes());
    }
    tile.terrain.encode(&mut output);
    output.extend_from_slice(&(tile.water.len() as u32).to_ne_bytes());
    for mesh in &tile.water {
        mesh.encode(&mut output);
    }
    output.extend_from_slice(&(tile.labels.len() as u32).to_ne_bytes());
    for label in tile.labels.iter() {
        for value in [label.name.len() as u32, label.kind as u32, label.rank] {
            output.extend_from_slice(&value.to_ne_bytes());
        }
        for value in label.position {
            output.extend_from_slice(&value.to_ne_bytes());
        }
        output.extend_from_slice(label.name.as_bytes());
    }
    output
}

// Unpack `encode` output; malformed bytes return an error.
pub(crate) fn decode(mut input: &[u8]) -> Result<TileData, TileError> {
    let [zoom, x, y] = read_numbers(&mut input)?;
    let id = TileInfo {
        zoom: u8::try_from(zoom).map_err(|_| TileError::InvalidMessage)?,
        x,
        y,
    };
    let terrain = Rc::new(Terrain::decode(&mut input)?);

    let [count] = read_numbers(&mut input)?;
    let water = (0..count)
        .map(|_| Mesh::decode(&mut input).map(Rc::new))
        .collect::<Result<_, _>>()?;
    let [count] = read_numbers(&mut input)?;
    let labels = (0..count)
        .map(|_| read_label(&mut input))
        .collect::<Result<_, _>>()?;
    if !input.is_empty() {
        return Err(TileError::InvalidMessage);
    }
    Ok(TileData {
        id,
        terrain,
        water,
        labels,
    })
}

fn read_label(input: &mut &[u8]) -> Result<Label, TileError> {
    let [length, kind, rank] = read_numbers(input)?;
    let mut position = [0.0; 3];
    for value in &mut position {
        let (bytes, rest) = input
            .split_first_chunk::<8>()
            .ok_or(TileError::InvalidMessage)?;
        *value = f64::from_ne_bytes(*bytes);
        *input = rest;
    }
    let (name, rest) = input
        .split_at_checked(length as usize)
        .ok_or(TileError::InvalidMessage)?;
    *input = rest;
    Ok(Label {
        name: String::from_utf8(name.to_vec()).map_err(|_| TileError::InvalidMessage)?,
        kind: [LabelKind::Place, LabelKind::Water]
            .into_iter()
            .find(|other| *other as u32 == kind)
            .ok_or(TileError::InvalidMessage)?,
        rank,
        position,
    })
}

fn read_numbers<const N: usize>(input: &mut &[u8]) -> Result<[u32; N], TileError> {
    let mut values = [0; N];
    for value in &mut values {
        let (bytes, rest) = input
            .split_first_chunk::<4>()
            .ok_or(TileError::InvalidMessage)?;
        *value = u32::from_ne_bytes(*bytes);
        *input = rest;
    }
    Ok(values)
}

#[cfg(test)]
pub(crate) fn fixture(land: &[[[f64; 3]; 3]], water: &[[[f64; 3]; 3]]) -> TileData {
    let mesh = |faces: &[[[f64; 3]; 3]]| Mesh {
        vertices: faces.iter().flatten().copied().collect(),
        indices: (0..faces.len() as u32)
            .map(|i| [3 * i, 3 * i + 1, 3 * i + 2])
            .collect(),
    };
    TileData {
        id: TileInfo {
            zoom: 0,
            x: 0,
            y: 0,
        },
        terrain: Rc::new(Terrain::fixture(mesh(land))),
        water: vec![Rc::new(mesh(water))],
        labels: Rc::new([]),
    }
}

#[cfg(test)]
mod tests {
    use {super::*, crate::tiles::Feature};

    #[test]
    fn labels_keep_important_names() {
        let id = TileInfo {
            zoom: 1,
            x: 1,
            y: 0,
        };
        let feature = |name: &str, class: &str, rank, geometry| Feature {
            class: Some(class.into()),
            subclass: None,
            name: Some(name.into()),
            rank,
            geometry,
            fill: None,
        };
        let point = |longitude| Geometry::Points(vec![[longitude, 40.0, 5.0]]);
        let mut places = vec![
            feature("Village", "village", Some(1), point(10.0)),
            feature("Outside", "city", Some(1), point(-10.0)),
            feature("Москва", "city", Some(1), point(10.0)),
        ];
        places.extend((0..20).map(|rank| {
            let name = format!("Town {rank}");
            feature(&name, "town", Some(40 - rank), point(10.0))
        }));
        let line = (0..5).map(|x| [f64::from(x), 40.0, 5.0]).collect();
        let layers = [
            Layer {
                name: PLACE_LAYER.into(),
                features: places,
            },
            Layer {
                name: WATER_NAME_LAYER.into(),
                features: vec![feature("Lake", "lake", None, Geometry::Lines(vec![line]))],
            },
        ];
        let labels = labels(id, &layers);
        assert_eq!(labels.len(), MAX_LABELS);
        assert_eq!(labels[0].name, "Lake");
        assert_eq!(labels[0].kind, LabelKind::Water);
        assert_eq!(labels[0].position, [2.0, 40.0, 5.0]);
        assert_eq!(labels[1].name, "Town 19");
        assert!(labels.is_sorted_by_key(|label| label.rank));
    }

    #[test]
    fn names_fit_the_font() {
        for (name, expected) in [
            ("Zürich", Some("Zürich")),
            ("Łódź", Some("Łódz")),
            ("Chișinău", Some("Chisinau")),
            ("Đà Nẵng", Some("Dà Nang")),
            ("Киев", None),
            ("", None),
        ] {
            assert_eq!(simplify(name).as_deref(), expected);
        }
    }

    #[test]
    fn tiles_round_trip_as_bytes() {
        let mut tile = fixture(
            &[[[0.0, 0.0, 10.0], [10.0, 0.0, 20.0], [0.0, 10.0, 30.0]]],
            &[[[1.0, 1.0, 11.0], [2.0, 1.0, 12.0], [1.0, 2.0, 13.0]]],
        );
        tile.id = TileInfo {
            zoom: 3,
            x: 5,
            y: 6,
        };
        tile.labels = Rc::new([Label {
            name: "Zürich".into(),
            kind: LabelKind::Water,
            rank: 7,
            position: [8.5, 47.4, 408.0],
        }]);
        let bytes = encode(&tile);
        let decoded = decode(&bytes).unwrap();

        assert_eq!(decoded.id, tile.id);
        assert_eq!(decoded.terrain.mesh.vertices, tile.terrain.mesh.vertices);
        assert_eq!(decoded.terrain.height([2.0, 2.0]), Some(16.0));
        assert_eq!(decoded.water.len(), 1);
        assert_eq!(decoded.water[0].indices, tile.water[0].indices);
        assert_eq!(decoded.labels, tile.labels);

        // Truncated or padded messages fail.
        assert!(decode(&bytes[..bytes.len() - 1]).is_err());
        assert!(decode(&[bytes.as_slice(), &[0]].concat()).is_err());
    }
}
