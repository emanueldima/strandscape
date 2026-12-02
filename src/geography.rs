use {
    crate::tiles::{Mesh, Terrain, TileInfo},
    std::rc::Rc,
};

pub(crate) use crate::tiles::TileError;
#[cfg(target_arch = "wasm32")]
pub(crate) use crate::tiles::TileSource;
#[cfg(target_arch = "wasm32")]
use {
    crate::tiles::Geometry,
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
        layers: Some(vec![WATER_LAYER.into(), RIVER_LAYER.into()]),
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
    })
}

#[cfg(target_arch = "wasm32")]
const WATER_LAYER: &str = "water";
#[cfg(target_arch = "wasm32")]
const RIVER_LAYER: &str = "waterway";
// Share of a tile's width; tiles are at most 768 CSS pixels wide, so at most 2 pixels.
#[cfg(target_arch = "wasm32")]
const RIVER_WIDTH: f64 = 1.0 / 384.0;

// Pack a tile for transfer between threads: id, terrain, then water meshes.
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
    output
}

// Unpack `encode` output; malformed bytes return an error.
pub(crate) fn decode(mut input: &[u8]) -> Result<TileData, TileError> {
    let mut header = [0; 3];
    for value in &mut header {
        let (bytes, rest) = input
            .split_first_chunk::<4>()
            .ok_or(TileError::InvalidMessage)?;
        *value = u32::from_ne_bytes(*bytes);
        input = rest;
    }
    let [zoom, x, y] = header;
    let id = TileInfo {
        zoom: u8::try_from(zoom).map_err(|_| TileError::InvalidMessage)?,
        x,
        y,
    };
    let terrain = Rc::new(Terrain::decode(&mut input)?);

    // The water count follows the terrain, so read it only now.
    let (count, rest) = input
        .split_first_chunk::<4>()
        .ok_or(TileError::InvalidMessage)?;
    input = rest;
    let water = (0..u32::from_ne_bytes(*count))
        .map(|_| Mesh::decode(&mut input).map(Rc::new))
        .collect::<Result<_, _>>()?;
    if !input.is_empty() {
        return Err(TileError::InvalidMessage);
    }
    Ok(TileData { id, terrain, water })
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let bytes = encode(&tile);
        let decoded = decode(&bytes).unwrap();

        assert_eq!(decoded.id, tile.id);
        assert_eq!(decoded.terrain.mesh.vertices, tile.terrain.mesh.vertices);
        assert_eq!(decoded.terrain.height([2.0, 2.0]), Some(16.0));
        assert_eq!(decoded.water.len(), 1);
        assert_eq!(decoded.water[0].indices, tile.water[0].indices);

        // Truncated or padded messages fail.
        assert!(decode(&bytes[..bytes.len() - 1]).is_err());
        assert!(decode(&[bytes.as_slice(), &[0]].concat()).is_err());
    }
}
