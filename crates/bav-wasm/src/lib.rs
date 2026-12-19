use bav_format::Movie;
use wasm_bindgen::prelude::*;

const DOTS: [(usize, usize, u8); 8] = [
    (0, 0, 0x01),
    (0, 1, 0x02),
    (0, 2, 0x04),
    (1, 0, 0x08),
    (1, 1, 0x10),
    (1, 2, 0x20),
    (0, 3, 0x40),
    (1, 3, 0x80),
];

#[wasm_bindgen]
pub struct BavPlayer {
    movie: Movie,
    prev_rows: Vec<String>,
}

#[wasm_bindgen]
impl BavPlayer {
    #[wasm_bindgen(constructor)]
    pub fn new(bytes: &[u8]) -> Result<Self, JsValue> {
        let movie =
            Movie::open(bytes.to_vec()).map_err(|error| JsValue::from_str(&error.to_string()))?;
        let text_rows = usize::from(movie.metadata().height).div_ceil(4);
        Ok(Self {
            movie,
            prev_rows: vec![String::new(); text_rows],
        })
    }

    pub fn fps(&self) -> u16 {
        self.movie.metadata().fps
    }

    pub fn frame_count(&self) -> u32 {
        self.movie.metadata().frame_count
    }

    pub fn text_rows(&self) -> usize {
        self.prev_rows.len()
    }

    pub fn render_diff(&mut self, frame_index: u32) -> Result<js_sys::Array, JsValue> {
        let meta = self.movie.metadata();
        let row_bytes = meta.row_bytes();
        let width = usize::from(meta.width);
        let height = usize::from(meta.height);
        let bits = self
            .movie
            .frame(frame_index)
            .map_err(|error| JsValue::from_str(&error.to_string()))?;

        let cols = width.div_ceil(2);
        let diffs = js_sys::Array::new();

        for (ry, prev) in self.prev_rows.iter_mut().enumerate() {
            let mut line = String::with_capacity(cols * 3);
            for cx in 0..cols {
                let mut mask = 0u8;
                for (dx, dy, bit) in DOTS {
                    let x = cx * 2 + dx;
                    let y = ry * 4 + dy;
                    if x < width
                        && y < height
                        && (bits[y * row_bytes + (x / 8)] & (0x80 >> (x % 8))) != 0
                    {
                        mask |= bit;
                    }
                }
                if let Some(ch) = char::from_u32(0x2800 + u32::from(mask)) {
                    line.push(ch);
                }
            }

            if *prev != line {
                *prev = line.clone();
                let entry = js_sys::Array::new_with_length(2);
                entry.set(0, JsValue::from(ry as u32));
                entry.set(1, JsValue::from(line));
                diffs.push(&entry);
            }
        }

        Ok(diffs)
    }
}
