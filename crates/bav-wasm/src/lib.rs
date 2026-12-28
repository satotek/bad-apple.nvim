use bav_format::Movie;
use bav_render::{RenderOptions, RenderScratch, RenderStyle};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct BavPlayer {
    movie: Movie,
    scratch: RenderScratch,
    options: RenderOptions,
    custom_size: Option<(usize, usize)>,
}

impl BavPlayer {
    fn from_bytes(bytes: &[u8]) -> Result<Self, bav_format::Error> {
        let movie = Movie::open(bytes.to_vec())?;
        Ok(Self {
            movie,
            scratch: RenderScratch::default(),
            options: RenderOptions::default(),
            custom_size: None,
        })
    }

    fn effective_size(&self) -> (usize, usize) {
        if let Some(size) = self.custom_size {
            return size;
        }
        let meta = self.movie.metadata();
        let width = usize::from(meta.width);
        let height = usize::from(meta.height);
        match self.options.style {
            RenderStyle::Braille => (width.div_ceil(2), height.div_ceil(4)),
            RenderStyle::HalfBlock => (width, height.div_ceil(2)),
        }
    }

    fn render_frame(&mut self, frame_index: u32) -> Result<(), bav_format::Error> {
        let meta = self.movie.metadata();
        let (cols, rows) = self.effective_size();
        let bits = self.movie.frame(frame_index)?;
        self.scratch
            .render(bits, meta.width, meta.height, cols, rows, self.options);
        Ok(())
    }
}

#[wasm_bindgen]
impl BavPlayer {
    #[wasm_bindgen(constructor)]
    pub fn new(bytes: &[u8]) -> Result<Self, JsValue> {
        Self::from_bytes(bytes).map_err(|error| JsValue::from_str(&error.to_string()))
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
        self.effective_size().1
    }

    pub fn text_cols(&self) -> usize {
        self.effective_size().0
    }

    pub fn set_options(&mut self, invert: bool, block_mode: bool) {
        let next_style = if block_mode {
            RenderStyle::HalfBlock
        } else {
            RenderStyle::Braille
        };
        if self.options.invert == invert && self.options.style == next_style {
            return;
        }
        self.options.invert = invert;
        self.options.style = next_style;
        self.scratch.clear_history();
    }

    pub fn set_invert(&mut self, invert: bool) {
        if self.options.invert == invert {
            return;
        }
        self.options.invert = invert;
        self.scratch.clear_history();
    }

    pub fn set_block_mode(&mut self, block_mode: bool) {
        let next_style = if block_mode {
            RenderStyle::HalfBlock
        } else {
            RenderStyle::Braille
        };
        if self.options.style == next_style {
            return;
        }
        self.options.style = next_style;
        self.scratch.clear_history();
    }

    pub fn set_dither(&mut self, dither: bool) {
        if self.options.dither == dither {
            return;
        }
        self.options.dither = dither;
        self.scratch.clear_history();
    }

    pub fn set_cell_aspect(&mut self, cell_aspect: f64) {
        if !cell_aspect.is_finite() || cell_aspect <= 0.1 || cell_aspect >= 4.0 {
            return;
        }
        if (self.options.cell_aspect - cell_aspect).abs() < f64::EPSILON {
            return;
        }
        self.options.cell_aspect = cell_aspect;
        self.scratch.clear_history();
    }

    pub fn resize(&mut self, cols: usize, rows: usize) {
        let next = Some((cols.max(1), rows.max(1)));
        if self.custom_size == next {
            return;
        }
        self.custom_size = next;
        self.scratch.clear_history();
    }

    pub fn reset_size(&mut self) {
        if self.custom_size.is_none() {
            return;
        }
        self.custom_size = None;
        self.scratch.clear_history();
    }

    pub fn invalidate(&mut self) {
        self.scratch.clear_history();
    }

    pub fn render_diff(&mut self, frame_index: u32) -> Result<js_sys::Array, JsValue> {
        self.render_frame(frame_index)
            .map_err(|error| JsValue::from_str(&error.to_string()))?;

        let diffs = js_sys::Array::new();
        for (ry, line) in self.scratch.changed_rows() {
            let entry = js_sys::Array::new_with_length(2);
            entry.set(0, JsValue::from(ry as u32));
            entry.set(1, JsValue::from(line));
            diffs.push(&entry);
        }
        self.scratch.commit_lines();
        Ok(diffs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_player(width: u16, height: u16, frames: &[Vec<u8>]) -> BavPlayer {
        let metadata = bav_format::Metadata {
            width,
            height,
            fps: 12,
            frame_count: frames.len() as u32,
            keyframe_interval: 12,
        };
        let encoded = bav_format::encode(metadata, frames).unwrap();
        BavPlayer::from_bytes(&encoded).unwrap()
    }

    fn render_diff_pairs(player: &mut BavPlayer, frame_index: u32) -> Vec<(usize, String)> {
        player.render_frame(frame_index).unwrap();
        let pairs = player
            .scratch
            .changed_rows()
            .map(|(row, line)| (row, line.to_string()))
            .collect();
        player.scratch.commit_lines();
        pairs
    }

    #[test]
    fn braille_and_block_rendering_respect_invert() {
        // 4x4 frame: top 2 rows lit (0xf0), bottom 2 rows dark (0x00).
        let frame = vec![0xf0u8, 0xf0, 0x00, 0x00];
        let mut player = make_player(4, 4, &[frame]);

        assert_eq!(player.text_cols(), 2);
        assert_eq!(player.text_rows(), 1);
        assert_eq!(render_diff_pairs(&mut player, 0), vec![(0, "⠛⠛".into())]);
        // Identical frame yields an empty diff until invalidated or option changed.
        assert!(render_diff_pairs(&mut player, 0).is_empty());

        player.set_options(true, false);
        assert_eq!(render_diff_pairs(&mut player, 0), vec![(0, "⣤⣤".into())]);

        player.set_options(false, true);
        assert_eq!(player.text_cols(), 4);
        assert_eq!(player.text_rows(), 2);
        assert_eq!(
            render_diff_pairs(&mut player, 0),
            vec![(0, "████".into()), (1, "    ".into())]
        );

        player.set_options(true, true);
        assert_eq!(
            render_diff_pairs(&mut player, 0),
            vec![(0, "    ".into()), (1, "████".into())]
        );
    }

    #[test]
    fn resize_and_dither_match_engine_renderer() {
        let mut checker = vec![0u8; 2 * 16];
        for y in 0..16 {
            let byte = if y % 2 == 0 { 0b1010_1010 } else { 0b0101_0101 };
            checker[y * 2] = byte;
            checker[y * 2 + 1] = byte;
        }
        let mut player = make_player(16, 16, &[checker]);

        player.resize(4, 2);
        assert_eq!(player.text_cols(), 4);
        assert_eq!(player.text_rows(), 2);

        player.set_dither(true);
        let diff = render_diff_pairs(&mut player, 0);
        assert_eq!(diff.len(), 2);
        assert_ne!(diff[0].1, "⠀⠀⠀⠀");
        assert_ne!(diff[0].1, "⣿⣿⣿⣿");

        player.invalidate();
        assert_eq!(render_diff_pairs(&mut player, 0).len(), 2);

        player.reset_size();
        assert_eq!(player.text_cols(), 8);
        assert_eq!(player.text_rows(), 4);
    }
}
