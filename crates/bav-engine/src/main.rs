use bav_format::Movie;
use bav_render::{RenderOptions, RenderScratch, RenderStyle};
use flate2::read::GzDecoder;
use rodio::{Decoder, DeviceSinkBuilder, Player};
use std::{
    env, fs,
    fs::File,
    io::{self, BufRead, Read, Write},
    process::ExitCode,
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

const MESSAGE_FRAME_PATCH: u8 = 1;
const MESSAGE_METADATA: u8 = 2;
const MESSAGE_ENDED: u8 = 3;
const PROTOCOL_VERSION: u16 = 2;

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
                        state.scratch.previous_lines(),
                        state.scratch.current_lines(),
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
                state.scratch.previous_lines(),
                state.scratch.current_lines(),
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
