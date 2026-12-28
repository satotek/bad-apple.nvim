use std::mem;

const DOTS: [[u8; 2]; 4] = [[0x01, 0x08], [0x02, 0x10], [0x04, 0x20], [0x40, 0x80]];
const BAYER4: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderStyle {
    Braille,
    HalfBlock,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderOptions {
    pub style: RenderStyle,
    pub invert: bool,
    pub dither: bool,
    pub cell_aspect: f64,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            style: RenderStyle::Braille,
            invert: false,
            dither: false,
            cell_aspect: 0.5,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Viewport {
    pub offset_x: usize,
    pub offset_y: usize,
    pub fit_w: usize,
    pub fit_h: usize,
}

pub fn style_subpixels(style: RenderStyle) -> (usize, usize) {
    match style {
        RenderStyle::Braille => (2, 4),
        RenderStyle::HalfBlock => (1, 2),
    }
}

pub fn compute_viewport(
    src_w: usize,
    src_h: usize,
    canvas_w: usize,
    canvas_h: usize,
    cell_aspect: f64,
) -> Viewport {
    // Both 2x4 Braille and 1x2 half-block cells have a 1:2 subpixel grid, so dot aspect is cell_aspect * 2.
    let dot_aspect = (cell_aspect * 2.0).clamp(0.2, 8.0);
    let src_ratio = src_w as f64 / src_h as f64;
    let canvas_phys_ratio = (canvas_w as f64 * dot_aspect) / canvas_h as f64;

    let (fit_w, fit_h) = if canvas_phys_ratio > src_ratio {
        let h = canvas_h;
        let w = ((h as f64 * src_ratio) / dot_aspect)
            .round()
            .clamp(1.0, canvas_w as f64) as usize;
        (w, h)
    } else {
        let w = canvas_w;
        let h = ((w as f64 * dot_aspect) / src_ratio)
            .round()
            .clamp(1.0, canvas_h as f64) as usize;
        (w, h)
    };

    Viewport {
        offset_x: (canvas_w - fit_w) / 2,
        offset_y: (canvas_h - fit_h) / 2,
        fit_w,
        fit_h,
    }
}

fn count_lit_in_rect(
    frame: &[u8],
    row_bytes: usize,
    x0: usize,
    x1: usize,
    y0: usize,
    y1: usize,
) -> usize {
    let mut lit = 0usize;
    let first_byte = x0 / 8;
    let last_byte = (x1 - 1) / 8;
    let first_mask = 0xffu8 >> (x0 % 8);
    let end_rem = x1 % 8;
    let last_mask = if end_rem == 0 {
        0xffu8
    } else {
        0xffu8 << (8 - end_rem)
    };

    for y in y0..y1 {
        let row_offset = y * row_bytes;
        if first_byte == last_byte {
            lit += (frame[row_offset + first_byte] & first_mask & last_mask).count_ones() as usize;
        } else {
            lit += (frame[row_offset + first_byte] & first_mask).count_ones() as usize;
            for b in (first_byte + 1)..last_byte {
                lit += frame[row_offset + b].count_ones() as usize;
            }
            lit += (frame[row_offset + last_byte] & last_mask).count_ones() as usize;
        }
    }
    lit
}

pub fn decide_dot(
    lit: usize,
    total: usize,
    dx: usize,
    dy: usize,
    dither: bool,
    prev: Option<bool>,
) -> bool {
    if lit == 0 {
        return false;
    }
    if lit == total {
        return true;
    }
    if dither {
        return lit * 16 >= total * (usize::from(BAYER4[dy & 3][dx & 3]) + 1);
    }
    // Apply temporal hysteresis around 50% to prevent single-dot edge flicker across frames.
    match prev {
        Some(true) => lit * 100 >= total * 45,
        Some(false) => lit * 100 >= total * 55,
        None => lit * 2 >= total,
    }
}

/// Reusable scratch buffers to keep steady-state frame rendering allocation-free.
#[derive(Default)]
pub struct RenderScratch {
    cached_key: Option<(u16, u16, usize, usize, RenderStyle, u64)>,
    vp: Viewport,
    x_bounds: Vec<(usize, usize)>,
    y_bounds: Vec<(usize, usize)>,
    prev_dots: Vec<bool>,
    curr_dots: Vec<bool>,
    has_prev_dots: bool,
    prev_lines: Vec<String>,
    curr_lines: Vec<String>,
}

impl RenderScratch {
    pub fn clear_history(&mut self) {
        self.has_prev_dots = false;
        self.prev_lines.clear();
    }

    fn ensure_layout(
        &mut self,
        width: u16,
        height: u16,
        columns: usize,
        rows: usize,
        style: RenderStyle,
        cell_aspect: f64,
    ) {
        let key = (width, height, columns, rows, style, cell_aspect.to_bits());
        if self.cached_key == Some(key) {
            return;
        }
        let (sub_w, sub_h) = style_subpixels(style);
        let src_w = usize::from(width);
        let src_h = usize::from(height);
        let canvas_w = columns * sub_w;
        let canvas_h = rows * sub_h;
        let vp = compute_viewport(src_w, src_h, canvas_w, canvas_h, cell_aspect);

        self.x_bounds.clear();
        self.x_bounds.extend((0..vp.fit_w).map(|dx| {
            let x0 = dx * src_w / vp.fit_w;
            let x1 = ((dx + 1) * src_w / vp.fit_w).max(x0 + 1).min(src_w);
            (x0, x1)
        }));
        self.y_bounds.clear();
        self.y_bounds.extend((0..vp.fit_h).map(|dy| {
            let y0 = dy * src_h / vp.fit_h;
            let y1 = ((dy + 1) * src_h / vp.fit_h).max(y0 + 1).min(src_h);
            (y0, y1)
        }));

        let total_dots = canvas_w * canvas_h;
        self.prev_dots.resize(total_dots, false);
        self.curr_dots.resize(total_dots, false);
        self.has_prev_dots = false;
        self.vp = vp;
        self.cached_key = Some(key);
    }

    pub fn render(
        &mut self,
        frame: &[u8],
        width: u16,
        height: u16,
        columns: usize,
        rows: usize,
        options: RenderOptions,
    ) {
        self.ensure_layout(
            width,
            height,
            columns,
            rows,
            options.style,
            options.cell_aspect,
        );
        let (sub_w, _sub_h) = style_subpixels(options.style);
        let row_bytes = usize::from(width).div_ceil(8);
        let canvas_w = columns * sub_w;
        let vp = self.vp;

        self.curr_dots.fill(false);

        for dy in 0..vp.fit_h {
            let cy = vp.offset_y + dy;
            let (y0, y1) = self.y_bounds[dy];
            let row_base = cy * canvas_w;
            for dx in 0..vp.fit_w {
                let cx = vp.offset_x + dx;
                let (x0, x1) = self.x_bounds[dx];
                let total = (x1 - x0) * (y1 - y0);
                let raw_lit = count_lit_in_rect(frame, row_bytes, x0, x1, y0, y1);
                let lit = if options.invert {
                    total - raw_lit
                } else {
                    raw_lit
                };
                let idx = row_base + cx;
                let prev = self.has_prev_dots.then(|| self.prev_dots[idx]);
                self.curr_dots[idx] = decide_dot(lit, total, dx, dy, options.dither, prev);
            }
        }

        if self.curr_lines.len() < rows {
            self.curr_lines
                .resize_with(rows, || String::with_capacity(columns * 3));
        } else {
            self.curr_lines.truncate(rows);
        }

        match options.style {
            RenderStyle::Braille => {
                for (cell_y, line) in self.curr_lines.iter_mut().enumerate() {
                    line.clear();
                    for cell_x in 0..columns {
                        let mut bits = 0_u8;
                        for (dot_y, dot_row) in DOTS.iter().enumerate() {
                            let row_base = (cell_y * 4 + dot_y) * canvas_w;
                            for (dot_x, dot) in dot_row.iter().enumerate() {
                                if self.curr_dots[row_base + cell_x * 2 + dot_x] {
                                    bits |= *dot;
                                }
                            }
                        }
                        line.push(
                            char::from_u32(0x2800 + u32::from(bits))
                                .expect("valid braille codepoint"),
                        );
                    }
                }
            }
            RenderStyle::HalfBlock => {
                for (cell_y, line) in self.curr_lines.iter_mut().enumerate() {
                    line.clear();
                    let top_base = (cell_y * 2) * canvas_w;
                    let bot_base = (cell_y * 2 + 1) * canvas_w;
                    for cell_x in 0..columns {
                        let ch = match (
                            self.curr_dots[top_base + cell_x],
                            self.curr_dots[bot_base + cell_x],
                        ) {
                            (false, false) => ' ',
                            (true, false) => '▀',
                            (false, true) => '▄',
                            (true, true) => '█',
                        };
                        line.push(ch);
                    }
                }
            }
        }

        mem::swap(&mut self.prev_dots, &mut self.curr_dots);
        self.has_prev_dots = true;
    }

    pub fn current_lines(&self) -> &[String] {
        &self.curr_lines
    }

    pub fn previous_lines(&self) -> &[String] {
        &self.prev_lines
    }

    pub fn changed_rows(&self) -> impl Iterator<Item = (usize, &str)> {
        self.curr_lines
            .iter()
            .enumerate()
            .filter(|(row, line)| self.prev_lines.get(*row) != Some(line))
            .map(|(row, line)| (row, line.as_str()))
    }

    pub fn commit_lines(&mut self) {
        mem::swap(&mut self.prev_lines, &mut self.curr_lines);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled_frame(width: u16, height: u16, on: bool) -> Vec<u8> {
        let row_bytes = usize::from(width).div_ceil(8);
        let mut data = vec![if on { 0xff } else { 0x00 }; row_bytes * usize::from(height)];
        let rem = usize::from(width) % 8;
        if on && rem != 0 {
            let mask = 0xffu8 << (8 - rem);
            for y in 0..usize::from(height) {
                data[y * row_bytes + row_bytes - 1] &= mask;
            }
        }
        data
    }

    fn render_once(
        frame: &[u8],
        width: u16,
        height: u16,
        columns: usize,
        rows: usize,
        options: RenderOptions,
    ) -> Vec<String> {
        let mut scratch = RenderScratch::default();
        scratch.render(frame, width, height, columns, rows, options);
        scratch.current_lines().to_vec()
    }

    #[test]
    fn preserves_aspect_ratio_with_pillarbox_and_letterbox() {
        let wide = compute_viewport(480, 360, 80, 40, 0.5);
        assert_eq!(wide.fit_h, 40);
        assert_eq!(wide.fit_w, 53);
        assert!(wide.offset_x > 0);
        assert_eq!(wide.offset_y, 0);

        let tall = compute_viewport(480, 360, 20 * 2, 20 * 4, 0.5);
        assert_eq!(tall.fit_w, 40);
        assert_eq!(tall.fit_h, 30);
        assert_eq!(tall.offset_x, 0);
        assert_eq!(tall.offset_y, 25);
    }

    #[test]
    fn invert_only_affects_video_viewport_not_letterbox() {
        let black = filled_frame(16, 12, false);
        let lines = render_once(
            &black,
            16,
            12,
            20,
            6,
            RenderOptions {
                style: RenderStyle::Braille,
                invert: true,
                dither: false,
                cell_aspect: 0.5,
            },
        );
        assert_eq!(lines.len(), 6);
        assert_eq!(lines[0].chars().count(), 20);
        assert_eq!(lines[0].chars().next(), Some('\u{2800}'));
        assert_eq!(lines[0].chars().last(), Some('\u{2800}'));
        assert!(lines[3].contains('\u{28ff}'));
    }

    #[test]
    fn half_block_renders_top_bottom_and_full_blocks() {
        let mut frame = vec![0u8; 4];
        frame[0] = 0xf0;
        frame[1] = 0xf0;
        let lines = render_once(
            &frame,
            4,
            4,
            4,
            2,
            RenderOptions {
                style: RenderStyle::HalfBlock,
                invert: false,
                dither: false,
                cell_aspect: 0.5,
            },
        );
        assert_eq!(lines, vec!["████", "    "]);

        let top_only = vec![0xf0, 0x00];
        let lines = render_once(
            &top_only,
            4,
            2,
            4,
            1,
            RenderOptions {
                style: RenderStyle::HalfBlock,
                invert: false,
                dither: false,
                cell_aspect: 0.5,
            },
        );
        assert_eq!(lines, vec!["▀▀▀▀"]);
    }

    #[test]
    fn scratch_reuses_buffers_across_frames_without_stale_lines() {
        let white = filled_frame(8, 8, true);
        let black = filled_frame(8, 8, false);
        let opts = RenderOptions::default();
        let mut scratch = RenderScratch::default();

        scratch.render(&white, 8, 8, 4, 2, opts);
        assert_eq!(scratch.current_lines().len(), 2);
        scratch.commit_lines();

        scratch.render(&black, 8, 8, 4, 2, opts);
        assert_eq!(scratch.current_lines(), &["⠀⠀⠀⠀", "⠀⠀⠀⠀"]);
        assert_ne!(scratch.previous_lines(), scratch.current_lines());
    }

    #[test]
    fn temporal_hysteresis_stabilizes_borderline_coverage() {
        assert!(decide_dot(50, 100, 0, 0, false, Some(true)));
        assert!(!decide_dot(50, 100, 0, 0, false, Some(false)));
        assert!(decide_dot(55, 100, 0, 0, false, Some(false)));
        assert!(!decide_dot(44, 100, 0, 0, false, Some(true)));
    }

    #[test]
    fn dither_preserves_solid_black_and_white_and_shades_midtones() {
        let white = filled_frame(8, 8, true);
        let black = filled_frame(8, 8, false);
        let opts = RenderOptions {
            style: RenderStyle::Braille,
            invert: false,
            dither: true,
            cell_aspect: 0.5,
        };
        assert_eq!(render_once(&white, 8, 8, 2, 1, opts), vec!["⣿⣿"]);
        assert_eq!(render_once(&black, 8, 8, 2, 1, opts), vec!["⠀⠀"]);

        let mut half = vec![0u8; 2 * 16];
        for y in 0..16 {
            let byte = if y % 2 == 0 { 0b1010_1010 } else { 0b0101_0101 };
            half[y * 2] = byte;
            half[y * 2 + 1] = byte;
        }
        let mid_lines = render_once(&half, 16, 16, 4, 2, opts);
        assert_ne!(mid_lines[0], "⠀⠀⠀⠀");
        assert_ne!(mid_lines[0], "⣿⣿⣿⣿");
    }
}
