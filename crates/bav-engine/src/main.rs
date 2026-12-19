use bav_format::Movie;
use flate2::read::GzDecoder;
use rodio::{Decoder, DeviceSinkBuilder, Player};
use std::{
    env, fs,
    fs::File,
    io::{self, BufRead, Read, Write},
    mem,
    process::ExitCode,
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

const MESSAGE_FRAME_PATCH: u8 = 1;
const MESSAGE_METADATA: u8 = 2;
const MESSAGE_ENDED: u8 = 3;
const PROTOCOL_VERSION: u16 = 2;
const DOTS: [[u8; 2]; 4] = [[0x01, 0x08], [0x02, 0x10], [0x04, 0x20], [0x40, 0x80]];
const BAYER4: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

enum Command {
    ToggleMute,
    TogglePause,
    Seek(f64),
    SeekRatio(f64),
    Restart,
    Resize(usize, usize),
    Invert(Option<bool>),
    Dither(Option<bool>),
    Style(Option<RenderStyle>),
    CellAspect(f64),
    Loop(Option<bool>),
    EndPause(Option<bool>),
    Speed(f64),
    Volume(f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RenderStyle {
    Braille,
    HalfBlock,
}

#[derive(Debug, Clone, Copy)]
struct RenderOptions {
    style: RenderStyle,
    invert: bool,
    dither: bool,
    cell_aspect: f64,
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

/// Reusable scratch buffers to keep steady-state frame rendering allocation-free.
#[derive(Default)]
struct RenderScratch {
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
    fn clear_history(&mut self) {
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

    fn render(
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

    fn commit_lines(&mut self) {
        mem::swap(&mut self.prev_lines, &mut self.curr_lines);
    }
}

fn style_subpixels(style: RenderStyle) -> (usize, usize) {
    match style {
        RenderStyle::Braille => (2, 4),
        RenderStyle::HalfBlock => (1, 2),
    }
}

struct Clock {
    base: Duration,
    started: Instant,
    paused: bool,
    speed: f64,
}

impl Clock {
    fn new() -> Self {
        Self {
            base: Duration::ZERO,
            started: Instant::now(),
            paused: false,
            speed: 1.0,
        }
    }

    fn position(&self) -> Duration {
        if self.paused {
            self.base
        } else {
            let delta = self.started.elapsed().as_secs_f64() * self.speed;
            self.base + Duration::from_secs_f64(delta)
        }
    }

    fn toggle_pause(&mut self) {
        if self.paused {
            self.started = Instant::now();
        } else {
            self.base = self.position();
        }
        self.paused = !self.paused;
    }

    fn pause_at(&mut self, position: Duration) {
        self.base = position;
        self.started = Instant::now();
        self.paused = true;
    }

    fn seek(&mut self, position: Duration) {
        self.base = position;
        self.started = Instant::now();
    }

    fn set_speed(&mut self, speed: f64) {
        self.base = self.position();
        self.started = Instant::now();
        self.speed = speed;
    }

    fn is_paused(&self) -> bool {
        self.paused
    }
}

struct AudioTrack {
    path: String,
    _sink: rodio::MixerDeviceSink,
    player: Player,
    finished: bool,
}

impl AudioTrack {
    fn start(path: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let mut sink = DeviceSinkBuilder::open_default_sink()?;
        // Avoid printing rodio's drop notice to stderr when playback ends normally.
        sink.log_on_drop(false);
        let player = Player::connect_new(sink.mixer());
        player.append(Decoder::try_from(File::open(path)?)?);
        Ok(Self {
            path: path.to_string(),
            _sink: sink,
            player,
            finished: false,
        })
    }

    fn position(&mut self, clock: &mut Clock) -> Duration {
        if self.finished {
            return clock.position();
        }
        if self.player.empty() {
            // Fall back to the internal clock if the audio track ends slightly before video.
            let end_pos = self.player.get_pos();
            clock.seek(end_pos);
            self.finished = true;
            return end_pos;
        }
        self.player.get_pos()
    }

    fn apply_volume(&self, muted: bool, volume: f32) {
        self.player.set_volume(if muted { 0.0 } else { volume });
    }

    fn set_speed(&self, speed: f64) {
        self.player.set_speed(speed as f32);
    }

    fn set_paused(&self, paused: bool) {
        if paused {
            self.player.pause();
        } else {
            self.player.play();
        }
    }

    fn seek(&mut self, target: Duration, clock: &mut Clock) {
        clock.seek(target);
        if self.finished {
            return;
        }
        if let Err(error) = self.player.try_seek(target) {
            eprintln!("audio seek failed: {error}");
        }
    }

    fn restart(&mut self, clock: &mut Clock, muted: bool, volume: f32, speed: f64) {
        clock.seek(Duration::ZERO);
        if self.finished {
            if let Ok(file) = File::open(&self.path)
                && let Ok(decoder) = Decoder::try_from(file)
            {
                self.player.clear();
                self.player.append(decoder);
                self.apply_volume(muted, volume);
                self.set_speed(speed);
                if clock.is_paused() {
                    self.player.pause();
                } else {
                    self.player.play();
                }
                self.finished = false;
            }
            return;
        }
        if let Err(error) = self.player.try_seek(Duration::ZERO) {
            eprintln!("audio seek failed: {error}");
        }
    }
}

struct EngineState {
    columns: usize,
    rows: usize,
    duration: f64,
    audio: Option<AudioTrack>,
    clock: Clock,
    muted: bool,
    volume: f32,
    speed: f64,
    looping: bool,
    end_pause: bool,
    ended_notified: bool,
    render_options: RenderOptions,
    scratch: RenderScratch,
    last_frame: Option<u32>,
}

impl EngineState {
    fn position(&mut self) -> Duration {
        match &mut self.audio {
            Some(track) => track.position(&mut self.clock),
            None => self.clock.position(),
        }
    }

    fn restart(&mut self) {
        if self.clock.is_paused() && self.ended_notified {
            self.clock.toggle_pause();
        }
        if let Some(track) = &mut self.audio {
            track.restart(&mut self.clock, self.muted, self.volume, self.speed);
        } else {
            self.clock.seek(Duration::ZERO);
        }
        self.ended_notified = false;
        self.invalidate_frame();
    }

    fn apply_command(&mut self, command: Command) {
        match command {
            Command::ToggleMute => {
                self.muted = !self.muted;
                if let Some(track) = &self.audio {
                    track.apply_volume(self.muted, self.volume);
                }
            }
            Command::TogglePause => {
                if self.ended_notified {
                    self.restart();
                    return;
                }
                self.clock.toggle_pause();
                if let Some(track) = &self.audio {
                    track.set_paused(self.clock.is_paused());
                }
            }
            Command::Seek(delta) => {
                let current = self.position().as_secs_f64();
                let target = Duration::from_secs_f64((current + delta).clamp(0.0, self.duration));
                if let Some(track) = &mut self.audio {
                    track.seek(target, &mut self.clock);
                } else {
                    self.clock.seek(target);
                }
                self.ended_notified = false;
                self.invalidate_frame();
            }
            Command::SeekRatio(ratio) => {
                let target = Duration::from_secs_f64(self.duration * ratio.clamp(0.0, 1.0));
                if let Some(track) = &mut self.audio {
                    track.seek(target, &mut self.clock);
                } else {
                    self.clock.seek(target);
                }
                self.ended_notified = false;
                self.invalidate_frame();
            }
            Command::Restart => {
                self.restart();
            }
            Command::Resize(new_columns, new_rows) => {
                self.columns = new_columns.max(1);
                self.rows = new_rows.max(1);
                self.invalidate_frame();
            }
            Command::Invert(explicit) => {
                self.render_options.invert = explicit.unwrap_or(!self.render_options.invert);
                self.invalidate_frame();
            }
            Command::Dither(explicit) => {
                self.render_options.dither = explicit.unwrap_or(!self.render_options.dither);
                self.invalidate_frame();
            }
            Command::Style(explicit) => {
                self.render_options.style = explicit.unwrap_or(match self.render_options.style {
                    RenderStyle::Braille => RenderStyle::HalfBlock,
                    RenderStyle::HalfBlock => RenderStyle::Braille,
                });
                self.invalidate_frame();
            }
            Command::CellAspect(aspect) => {
                if aspect.is_finite() && aspect > 0.1 && aspect < 4.0 {
                    self.render_options.cell_aspect = aspect;
                    self.invalidate_frame();
                }
            }
            Command::Loop(explicit) => {
                self.looping = explicit.unwrap_or(!self.looping);
            }
            Command::EndPause(explicit) => {
                self.end_pause = explicit.unwrap_or(!self.end_pause);
            }
            Command::Speed(speed) => {
                if speed.is_finite() {
                    let clamped = speed.clamp(0.25, 4.0);
                    self.speed = clamped;
                    self.clock.set_speed(clamped);
                    if let Some(track) = &self.audio {
                        track.set_speed(clamped);
                    }
                }
            }
            Command::Volume(volume) => {
                if volume.is_finite() {
                    self.volume = volume.clamp(0.0, 2.0);
                    if let Some(track) = &self.audio {
                        track.apply_volume(self.muted, self.volume);
                    }
                }
            }
        }
    }

    fn invalidate_frame(&mut self) {
        self.last_frame = None;
        self.scratch.clear_history();
    }
}

fn read_movie_bytes(path: &str) -> io::Result<Vec<u8>> {
    let raw = fs::read(path)?;
    // Support transparent decompression of .bav.gz files while keeping bav-format dependency-free.
    if raw.len() >= 2 && raw[0] == 0x1f && raw[1] == 0x8b {
        let mut decoder = GzDecoder::new(raw.as_slice());
        let mut decompressed = Vec::new();
        decoder.read_to_end(&mut decompressed)?;
        Ok(decompressed)
    } else {
        Ok(raw)
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("bav-engine: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    if !(4..=5).contains(&args.len()) {
        return Err("usage: bav-engine MOVIE.bav[.gz] COLUMNS ROWS [AUDIO.mp3]".into());
    }
    let columns: usize = args[2].parse()?;
    let rows: usize = args[3].parse()?;
    if columns == 0 || rows == 0 {
        return Err("display dimensions must be positive".into());
    }
    let mut movie = Movie::open(read_movie_bytes(&args[1])?)?;
    let metadata = movie.metadata();
    let audio_path = args.get(4);
    let audio = audio_path.and_then(|path| match AudioTrack::start(path) {
        Ok(track) => Some(track),
        Err(error) => {
            eprintln!("audio unavailable, continuing silently: {error}");
            None
        }
    });
    let commands = listen_for_commands();
    let mut state = EngineState {
        columns,
        rows,
        duration: f64::from(metadata.frame_count) / f64::from(metadata.fps),
        audio,
        clock: Clock::new(),
        muted: false,
        volume: 1.0,
        speed: 1.0,
        looping: false,
        end_pause: false,
        ended_notified: false,
        render_options: RenderOptions::default(),
        scratch: RenderScratch::default(),
        last_frame: None,
    };
    let stdout = io::stdout();
    let mut output = stdout.lock();

    write_metadata(&mut output, metadata)?;

    loop {
        while let Ok(command) = commands.try_recv() {
            state.apply_command(command);
        }

        let elapsed = state.position().as_secs_f64();
        let raw_frame_index = (elapsed * f64::from(metadata.fps)).floor() as u32;
        let frame_index = if raw_frame_index >= metadata.frame_count {
            if state.looping {
                state.restart();
                continue;
            }
            if state.end_pause {
                let last_idx = metadata.frame_count - 1;
                if state.last_frame != Some(last_idx) {
                    let frame = movie.frame(last_idx)?;
                    state.scratch.render(
                        frame,
                        metadata.width,
                        metadata.height,
                        state.columns,
                        state.rows,
                        state.render_options,
                    );
                    write_patch(
                        &mut output,
                        last_idx,
                        &state.scratch.prev_lines,
                        &state.scratch.curr_lines,
                    )?;
                    state.scratch.commit_lines();
                    state.last_frame = Some(last_idx);
                }
                if !state.ended_notified {
                    state
                        .clock
                        .pause_at(Duration::from_secs_f64(state.duration));
                    if let Some(track) = &state.audio {
                        track.set_paused(true);
                    }
                    write_ended(&mut output)?;
                    state.ended_notified = true;
                }
                last_idx
            } else {
                break;
            }
        } else {
            raw_frame_index
        };

        if state.last_frame != Some(frame_index) {
            let frame = movie.frame(frame_index)?;
            state.scratch.render(
                frame,
                metadata.width,
                metadata.height,
                state.columns,
                state.rows,
                state.render_options,
            );
            write_patch(
                &mut output,
                frame_index,
                &state.scratch.prev_lines,
                &state.scratch.curr_lines,
            )?;
            state.scratch.commit_lines();
            state.last_frame = Some(frame_index);
        }

        if state.clock.is_paused() {
            // Block on incoming commands while paused instead of polling.
            match commands.recv() {
                Ok(command) => state.apply_command(command),
                Err(_) => break,
            }
        } else {
            let next_frame_secs = f64::from(frame_index + 1) / f64::from(metadata.fps);
            let wait_secs = ((next_frame_secs - elapsed) / state.speed).clamp(0.001, 0.05);
            match commands.recv_timeout(Duration::from_secs_f64(wait_secs)) {
                Ok(command) => state.apply_command(command),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    }
    Ok(())
}

fn listen_for_commands() -> Receiver<Command> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            if let Some(command) = parse_command(&line)
                && sender.send(command).is_err()
            {
                break;
            }
        }
    });
    receiver
}

fn parse_bool_arg(token: Option<&str>) -> Option<bool> {
    match token {
        Some("1" | "true" | "on") => Some(true),
        Some("0" | "false" | "off") => Some(false),
        _ => None,
    }
}

fn parse_style_arg(token: Option<&str>) -> Option<RenderStyle> {
    match token {
        Some("braille") => Some(RenderStyle::Braille),
        Some("block" | "halfblock" | "half-block") => Some(RenderStyle::HalfBlock),
        _ => None,
    }
}

fn parse_command(line: &str) -> Option<Command> {
    let mut parts = line.split_whitespace();
    match parts.next()? {
        "m" => Some(Command::ToggleMute),
        "p" => Some(Command::TogglePause),
        "seek" => Some(Command::Seek(parts.next()?.parse().ok()?)),
        "seek_ratio" => Some(Command::SeekRatio(parts.next()?.parse().ok()?)),
        "restart" => Some(Command::Restart),
        "resize" => Some(Command::Resize(
            parts.next()?.parse().ok()?,
            parts.next()?.parse().ok()?,
        )),
        "invert" => Some(Command::Invert(parse_bool_arg(parts.next()))),
        "dither" => Some(Command::Dither(parse_bool_arg(parts.next()))),
        "style" => Some(Command::Style(parse_style_arg(parts.next()))),
        "aspect" => Some(Command::CellAspect(parts.next()?.parse().ok()?)),
        "loop" => Some(Command::Loop(parse_bool_arg(parts.next()))),
        "end_pause" => Some(Command::EndPause(parse_bool_arg(parts.next()))),
        "speed" => Some(Command::Speed(parts.next()?.parse().ok()?)),
        "volume" => Some(Command::Volume(parts.next()?.parse().ok()?)),
        _ => None,
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Viewport {
    offset_x: usize,
    offset_y: usize,
    fit_w: usize,
    fit_h: usize,
}

fn compute_viewport(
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

fn decide_dot(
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

fn write_metadata(output: &mut impl Write, metadata: bav_format::Metadata) -> io::Result<()> {
    let payload_size: u32 = 1 + 2 + 4 + 2 + 2 + 2;
    output.write_all(&payload_size.to_le_bytes())?;
    output.write_all(&[MESSAGE_METADATA])?;
    output.write_all(&metadata.fps.to_le_bytes())?;
    output.write_all(&metadata.frame_count.to_le_bytes())?;
    output.write_all(&metadata.width.to_le_bytes())?;
    output.write_all(&metadata.height.to_le_bytes())?;
    output.write_all(&PROTOCOL_VERSION.to_le_bytes())?;
    output.flush()
}

fn write_ended(output: &mut impl Write) -> io::Result<()> {
    let payload_size: u32 = 1;
    output.write_all(&payload_size.to_le_bytes())?;
    output.write_all(&[MESSAGE_ENDED])?;
    output.flush()
}

fn write_patch(
    output: &mut impl Write,
    frame_index: u32,
    previous: &[String],
    current: &[String],
) -> io::Result<()> {
    let changed: Vec<(u16, &[u8])> = current
        .iter()
        .enumerate()
        .filter(|(row, line)| previous.get(*row) != Some(line))
        .map(|(row, line)| (row as u16, line.as_bytes()))
        .collect();
    let payload_size = 1
        + 4
        + 2
        + 2
        + changed
            .iter()
            .map(|(_, line)| 2 + 4 + line.len())
            .sum::<usize>();
    output.write_all(&(payload_size as u32).to_le_bytes())?;
    output.write_all(&[MESSAGE_FRAME_PATCH])?;
    output.write_all(&frame_index.to_le_bytes())?;
    output.write_all(&(current.len() as u16).to_le_bytes())?;
    output.write_all(&(changed.len() as u16).to_le_bytes())?;
    for (row, line) in changed {
        output.write_all(&row.to_le_bytes())?;
        output.write_all(&(line.len() as u32).to_le_bytes())?;
        output.write_all(line)?;
    }
    output.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};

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
        scratch.curr_lines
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
        assert_eq!(scratch.curr_lines.len(), 2);
        scratch.commit_lines();

        scratch.render(&black, 8, 8, 4, 2, opts);
        assert_eq!(scratch.curr_lines, vec!["⠀⠀⠀⠀", "⠀⠀⠀⠀"]);
        assert_ne!(scratch.prev_lines, scratch.curr_lines);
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

    #[test]
    fn reads_both_raw_and_gzipped_bav_files() {
        let metadata = bav_format::Metadata {
            width: 8,
            height: 4,
            fps: 12,
            frame_count: 1,
            keyframe_interval: 12,
        };
        let raw = bav_format::encode(metadata, &[vec![0xff; 4]]).unwrap();
        let dir = env::temp_dir();
        let raw_path = dir.join("bav_engine_test_raw.bav");
        let gz_path = dir.join("bav_engine_test_gz.bav.gz");

        fs::write(&raw_path, &raw).unwrap();
        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        gz.write_all(&raw).unwrap();
        fs::write(&gz_path, gz.finish().unwrap()).unwrap();

        assert_eq!(read_movie_bytes(raw_path.to_str().unwrap()).unwrap(), raw);
        assert_eq!(read_movie_bytes(gz_path.to_str().unwrap()).unwrap(), raw);

        let _ = fs::remove_file(raw_path);
        let _ = fs::remove_file(gz_path);
    }

    #[test]
    fn write_metadata_includes_protocol_version() {
        let metadata = bav_format::Metadata {
            width: 480,
            height: 360,
            fps: 30,
            frame_count: 6573,
            keyframe_interval: 30,
        };
        let mut buf = Vec::new();
        write_metadata(&mut buf, metadata).unwrap();

        let payload_len = u32::from_le_bytes(buf[0..4].try_into().unwrap()) as usize;
        assert_eq!(payload_len, 13);
        assert_eq!(buf.len(), 4 + payload_len);
        assert_eq!(buf[4], MESSAGE_METADATA);
        assert_eq!(u16::from_le_bytes(buf[5..7].try_into().unwrap()), 30);
        assert_eq!(u32::from_le_bytes(buf[7..11].try_into().unwrap()), 6573);
        assert_eq!(u16::from_le_bytes(buf[11..13].try_into().unwrap()), 480);
        assert_eq!(u16::from_le_bytes(buf[13..15].try_into().unwrap()), 360);
        assert_eq!(
            u16::from_le_bytes(buf[15..17].try_into().unwrap()),
            PROTOCOL_VERSION
        );
    }

    #[test]
    fn write_patch_encodes_total_rows_and_only_changed_lines() {
        let prev = vec!["⠀⠀".to_string(), "⠀⠀".to_string(), "⠀⠀".to_string()];
        let curr = vec!["⠀⠀".to_string(), "⣿⠀".to_string()];
        let mut buf = Vec::new();
        write_patch(&mut buf, 42, &prev, &curr).unwrap();

        let payload_len = u32::from_le_bytes(buf[0..4].try_into().unwrap()) as usize;
        assert_eq!(buf.len(), 4 + payload_len);
        assert_eq!(buf[4], MESSAGE_FRAME_PATCH);
        assert_eq!(u32::from_le_bytes(buf[5..9].try_into().unwrap()), 42);
        assert_eq!(u16::from_le_bytes(buf[9..11].try_into().unwrap()), 2);
        assert_eq!(u16::from_le_bytes(buf[11..13].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(buf[13..15].try_into().unwrap()), 1);
    }
}
