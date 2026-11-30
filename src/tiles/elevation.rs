use {
    super::{TileError, TileInfo},
    std::{collections::HashMap, io::Cursor, rc::Rc},
};

pub(super) struct Grid {
    heights: Vec<f64>,
}

pub(super) struct Footprint {
    pub(super) pixels: [(TileInfo, usize); 4],
    fraction: [f64; 2],
}

pub(super) const TILE_SIZE: usize = 256;
const TERRARIUM_OFFSET: f64 = 32768.0;
const CHANNEL_BASE: f64 = 256.0;

impl Grid {
    pub(super) fn decode(bytes: &[u8]) -> Result<Self, TileError> {
        let mut decoder = png::Decoder::new(Cursor::new(bytes));
        decoder.set_transformations(png::Transformations::EXPAND);
        let mut reader = decoder.read_info()?;
        let info = reader.info();
        if info.width != TILE_SIZE as u32 || info.height != TILE_SIZE as u32 {
            return Err(TileError::InvalidElevation);
        }
        let mut buffer = vec![
            0;
            reader
                .output_buffer_size()
                .ok_or(TileError::InvalidElevation)?
        ];
        let info = reader.next_frame(&mut buffer)?;
        if info.bit_depth != png::BitDepth::Eight {
            return Err(TileError::InvalidElevation);
        }
        let channels = match info.color_type {
            png::ColorType::Rgb => 3,
            png::ColorType::Rgba => 4,
            _ => return Err(TileError::InvalidElevation),
        };

        // Decode numeric RGB values directly; PNG color profiles must not alter heights.
        let mut heights = Vec::with_capacity(TILE_SIZE * TILE_SIZE);
        for pixel in buffer[..info.buffer_size()].chunks_exact(channels) {
            if channels == 4 && pixel[3] != u8::MAX {
                return Err(TileError::InvalidElevation);
            }
            heights.push(
                f64::from(pixel[0]) * CHANNEL_BASE
                    + f64::from(pixel[1])
                    + f64::from(pixel[2]) / CHANNEL_BASE
                    - TERRARIUM_OFFSET,
            );
        }
        Ok(Self { heights })
    }
}

pub(super) fn footprint(point: [f64; 2], zoom: u8) -> Result<Footprint, TileError> {
    let width = i64::from(1_u32 << zoom) * TILE_SIZE as i64;
    if !point.iter().all(|value| value.is_finite()) || point[1] < 0.0 || point[1] > width as f64 {
        return Err(TileError::MissingElevation);
    }

    // Samples lie at pixel centers. Interpolation can span neighboring tiles.
    let [x, y] = point.map(|value| value - 0.5);
    let [left, top] = [x.floor() as i64, y.floor() as i64];
    let pixels = [
        (left, top),
        (left + 1, top),
        (left, top + 1),
        (left + 1, top + 1),
    ]
    .map(|(column, row)| {
        let column = column.rem_euclid(width);
        let row = row.clamp(0, width - 1);
        let info = TileInfo {
            zoom,
            x: (column / TILE_SIZE as i64) as u32,
            y: (row / TILE_SIZE as i64) as u32,
        };
        let index = (row as usize % TILE_SIZE) * TILE_SIZE + column as usize % TILE_SIZE;
        (info, index)
    });
    Ok(Footprint {
        pixels,
        fraction: [x - x.floor(), y - y.floor()],
    })
}

pub(super) fn sample(
    point: [f64; 2],
    zoom: u8,
    grids: &HashMap<TileInfo, Rc<Grid>>,
) -> Result<f64, TileError> {
    let footprint = footprint(point, zoom)?;
    let mut heights = [0.0; 4];
    for (height, (info, index)) in heights.iter_mut().zip(footprint.pixels) {
        *height = grids.get(&info).ok_or(TileError::MissingElevation)?.heights[index];
    }
    let [x, y] = footprint.fraction;
    let top = heights[0] * (1.0 - x) + heights[1] * x;
    let bottom = heights[2] * (1.0 - x) + heights[3] * x;
    Ok(top * (1.0 - y) + bottom * y)
}
