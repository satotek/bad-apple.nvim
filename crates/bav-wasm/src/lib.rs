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

const HALF_BLOCKS: [char; 4] = [' ', '▀', '▄', '█'];

#[wasm_bindgen]
pub struct BavPlayer {
    movie: Movie,
    prev_rows: Vec<String>,
    invert: bool,
    block_mode: bool,
}

fn render_braille_line(
    bits: &[u8],
    row_bytes: usize,
    width: usize,
    height: usize,
    ry: usize,
    invert: bool,
) -> String {
    let cols = width.div_ceil(2);
    let mut line = String::with_capacity(cols * 3);
    for cx in 0..cols {
        let mut mask = 0u8;
        for (dx, dy, bit) in DOTS {
            let x = cx * 2 + dx;
            let y = ry * 4 + dy;
            if x < width && y < height {
                let lit = (bits[y * row_bytes + (x / 8)] & (0x80 >> (x % 8))) != 0;
                if lit ^ invert {
                    mask |= bit;
                }
            }
        }
        if let Some(ch) = char::from_u32(0x2800 + u32::from(mask)) {
            line.push(ch);
        }
    }
    line
}

fn render_block_line(
    bits: &[u8],
    row_bytes: usize,
    width: usize,
    height: usize,
    ry: usize,
    invert: bool,
) -> String {
    let mut line = String::with_capacity(width * 3);
    let y_top = ry * 2;
    let y_bot = y_top + 1;
    for x in 0..width {
        let byte_idx = x / 8;
        let bit_mask = 0x80 >> (x % 8);
        let top = if y_top < height {
            ((bits[y_top * row_bytes + byte_idx] & bit_mask) != 0) ^ invert
        } else {
            false
        };
        let bot = if y_bot < height {
            ((bits[y_bot * row_bytes + byte_idx] & bit_mask) != 0) ^ invert
        } else {
            false
        };
        let idx = usize::from(top) | (usize::from(bot) << 1);
        line.push(HALF_BLOCKS[idx]);
    }
    line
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
            invert: false,
            block_mode: false,
        })
    }

    pub fn fps(&self) -> u16 {
        self.movie.metadata().fps
    }

    pub fn frame_count(&self) -> u32 {
        self.movie.metadata().frame_count
    }

    pub fn width(&self) -> u16 {
        self.movie.metadata().width
    }

    pub fn height(&self) -> u16 {
        self.movie.metadata().height
    }

    pub fn text_rows(&self) -> usize {
        self.prev_rows.len()
    }

    pub fn text_cols(&self) -> usize {
        let width = usize::from(self.movie.metadata().width);
        if self.block_mode {
            width
        } else {
            width.div_ceil(2)
        }
    }

    pub fn set_options(&mut self, invert: bool, block_mode: bool) {
        if self.invert == invert && self.block_mode == block_mode {
            return;
        }
        self.invert = invert;
        self.block_mode = block_mode;
        let height = usize::from(self.movie.metadata().height);
        let rows = if block_mode {
            height.div_ceil(2)
        } else {
            height.div_ceil(4)
        };
        self.prev_rows = vec![String::new(); rows];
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

        let invert = self.invert;
        let block_mode = self.block_mode;
        let diffs = js_sys::Array::new();

        for (ry, prev) in self.prev_rows.iter_mut().enumerate() {
            let line = if block_mode {
                render_block_line(bits, row_bytes, width, height, ry, invert)
            } else {
                render_braille_line(bits, row_bytes, width, height, ry, invert)
            };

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn braille_and_block_rendering_respect_invert() {
        // 4x4 frame: top 2 rows lit (0xf0), bottom 2 rows dark (0x00).
        let bits = [0xf0u8, 0xf0, 0x00, 0x00];
        let braille_normal = render_braille_line(&bits, 1, 4, 4, 0, false);
        let braille_inverted = render_braille_line(&bits, 1, 4, 4, 0, true);
        assert_eq!(braille_normal, "⠛⠛");
        assert_eq!(braille_inverted, "⣤⣤");

        let block_top = render_block_line(&bits, 1, 4, 4, 0, false);
        let block_bot = render_block_line(&bits, 1, 4, 4, 1, false);
        assert_eq!(block_top, "████");
        assert_eq!(block_bot, "    ");

        let block_top_inv = render_block_line(&bits, 1, 4, 4, 0, true);
        let block_bot_inv = render_block_line(&bits, 1, 4, 4, 1, true);
        assert_eq!(block_top_inv, "    ");
        assert_eq!(block_bot_inv, "████");
    }
}
