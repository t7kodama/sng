//! Films `sng` in a virtual terminal.
//!
//! capture --size 200x50 --out DIR [--video FILE.mp4] [--px 16] -- SCRIPT...
//!
//! The script is a list of words:
//!   wait:SECONDS  key:TEXT  esc  enter  click:TEXT  shot:NAME  size:WxH  until:TEXT
use anyhow::{anyhow, Context, Result};
use sng::gfx::color::xterm;
use sng::proto::{attr, Color, Cursor, CursorShape};
use sng::server::emulator::View;
use sng::server::pane::{Launch, Pane};
use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const FPS: u32 = 30;

struct Fonts {
    faces: Vec<fontdue::Font>,
    bold: fontdue::Font,
    px: f32,
    cache: HashMap<(char, bool), (fontdue::Metrics, Vec<u8>)>,
}

struct Camera {
    fonts: Fonts,
    cw: usize,
    ch: usize,
    base: usize,
}

fn font(path: &str, index: u32) -> Result<fontdue::Font> {
    let data = std::fs::read(path).with_context(|| path.to_string())?;
    fontdue::Font::from_bytes(data, fontdue::FontSettings { collection_index: index, scale: 40.0, ..Default::default() }).map_err(|e| anyhow!(e))
}

impl Camera {
    fn new(px: f32) -> Result<Camera> {
        let mono = "/usr/share/fonts/truetype/jetbrains-mono/JetBrainsMono-Regular.ttf";
        let faces = vec![
            font(mono, 0)?,
            font("/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf", 0)?,
            font("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 5).or_else(|_| font("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 0))?,
        ];
        let bold = font("/usr/share/fonts/truetype/jetbrains-mono/JetBrainsMono-Bold.ttf", 0)?;
        let m = faces[0].metrics('M', px);
        let l = faces[0].horizontal_line_metrics(px).unwrap();
        // Even numbers, so that half blocks and video encoders are happy.
        let cw = (m.advance_width.round() as usize).next_multiple_of(2);
        let ch = ((l.ascent - l.descent + l.line_gap).round() as usize).next_multiple_of(2);
        Ok(Camera { fonts: Fonts { faces, bold, px, cache: HashMap::new() }, cw, ch, base: l.ascent.round() as usize })
    }

    fn shoot(&mut self, v: &View) -> (usize, usize, Vec<u8>) {
        let (w, h) = (v.cols as usize * self.cw, v.rows as usize * self.ch);
        let mut img = vec![0u8; w * h * 3];
        let rgb = |c: Color, default: (u8, u8, u8)| match c {
            Color::Default => default,
            Color::Idx(i) => xterm(i),
            Color::Rgb(r, g, b) => (r, g, b),
        };
        // Grounds first, then characters: wide ones reach into the next cell.
        for (pass, y) in (0..2).flat_map(|p| (0..v.rows as usize).map(move |y| (p, y))) {
            let line = &v.lines[y];
            for x in 0..v.cols as usize {
                let blank = Default::default();
                let c = line.get(x).unwrap_or(&blank);
                let (mut fg, mut bg) = (rgb(c.fg, (220, 224, 232)), rgb(c.bg, (12, 12, 16)));
                if c.attrs & attr::REVERSE != 0 {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if c.attrs & attr::DIM != 0 {
                    fg = sng::gfx::color::mix(bg, fg, 0.55);
                }
                let (px, py) = (x * self.cw, y * self.ch);
                if pass == 0 {
                    fill(&mut img, w, px, py, self.cw, self.ch, bg);
                    continue;
                }
                if c.ch != ' ' && c.ch != '\0' && !self.block(&mut img, w, px, py, c.ch, fg) {
                    self.glyph(&mut img, w, h, px, py, c.ch, c.attrs & attr::BOLD != 0, fg);
                }
                if c.attrs & (attr::UNDERLINE | attr::UNDERCURL) != 0 {
                    fill(&mut img, w, px, py + self.ch - 2, self.cw, 1, fg);
                }
            }
        }
        if let Cursor { x, y, visible: true, shape } = v.cursor {
            let (px, py) = (x as usize * self.cw, y as usize * self.ch);
            if shape == CursorShape::Bar {
                fill(&mut img, w, px, py, 2, self.ch, (235, 245, 255));
            } else {
                for yy in py..py + self.ch {
                    for xx in px..(px + self.cw).min(w) {
                        for k in 0..3 {
                            img[(yy * w + xx) * 3 + k] = 255 - img[(yy * w + xx) * 3 + k];
                        }
                    }
                }
            }
        }
        (w, h, img)
    }

    /// Block elements and braille, drawn to the pixel as real terminals do.
    fn block(&self, img: &mut [u8], w: usize, x: usize, y: usize, ch: char, fg: (u8, u8, u8)) -> bool {
        let (cw, chh) = (self.cw, self.ch);
        match ch {
            '▀' => fill(img, w, x, y, cw, chh / 2, fg),
            '▁'..='█' => {
                let n = (ch as usize - '▁' as usize + 1) * chh / 8;
                fill(img, w, x, y + chh - n, cw, n, fg)
            }
            '▉'..='▏' => fill(img, w, x, y, cw * (8 - (ch as usize - '▉' as usize + 1)) / 8, chh, fg),
            '▐' => fill(img, w, x + cw / 2, y, cw - cw / 2, chh, fg),
            '▖'..='▟' => {
                let quads = [4, 8, 1, 13, 9, 7, 11, 2, 6, 14][ch as usize - '▖' as usize];
                for (i, (dx, dy)) in [(0, 0), (1, 0), (0, 1), (1, 1)].into_iter().enumerate() {
                    if quads & (1 << i) != 0 {
                        fill(img, w, x + dx * cw / 2, y + dy * chh / 2, cw / 2, chh / 2, fg);
                    }
                }
            }
            '\u{2800}'..='\u{28ff}' => {
                let bits = ch as u32 - 0x2800;
                for (i, (dx, dy)) in [(0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2), (0, 3), (1, 3)].into_iter().enumerate() {
                    if bits & (1 << i) != 0 {
                        let s = (cw / 4).max(2);
                        fill(img, w, x + cw / 4 + dx * cw / 2 - s / 2, y + chh / 8 + dy * chh / 4 - s / 2, s, s, fg);
                    }
                }
            }
            _ => return false,
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn glyph(&mut self, img: &mut [u8], w: usize, h: usize, x: usize, y: usize, ch: char, bold: bool, fg: (u8, u8, u8)) {
        let f = &mut self.fonts;
        let (m, bits) = f.cache.entry((ch, bold)).or_insert_with(|| {
            let bolded = bold && f.bold.lookup_glyph_index(ch) != 0;
            let face = if bolded { &f.bold } else { f.faces.iter().find(|t| t.lookup_glyph_index(ch) != 0).unwrap_or(&f.faces[0]) };
            face.rasterize(ch, f.px)
        });
        let top = y as i32 + self.base as i32 - m.height as i32 - m.ymin;
        for gy in 0..m.height {
            for gx in 0..m.width {
                let a = bits[gy * m.width + gx] as u32;
                let (px, py) = (x as i32 + m.xmin + gx as i32, top + gy as i32);
                if a == 0 || px < 0 || py < 0 || px >= w as i32 || py >= h as i32 {
                    continue;
                }
                let i = (py as usize * w + px as usize) * 3;
                for (k, c) in [fg.0, fg.1, fg.2].into_iter().enumerate() {
                    img[i + k] = ((img[i + k] as u32 * (255 - a) + c as u32 * a) / 255) as u8;
                }
            }
        }
    }
}

fn fill(img: &mut [u8], w: usize, x: usize, y: usize, fw: usize, fh: usize, c: (u8, u8, u8)) {
    for yy in y..y + fh {
        for xx in x..(x + fw).min(w) {
            let i = (yy * w + xx) * 3;
            if let Some(p) = img.get_mut(i..i + 3) {
                p.copy_from_slice(&[c.0, c.1, c.2]);
            }
        }
    }
}

fn save_png(path: &std::path::Path, (w, h, data): &(usize, usize, Vec<u8>)) -> Result<()> {
    let mut e = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(path)?), *w as u32, *h as u32);
    e.set_color(png::ColorType::Rgb);
    e.set_depth(png::BitDepth::Eight);
    e.write_header()?.write_image_data(data)?;
    Ok(())
}

/// The encoder and the size it was started with.
type Encoder = (Child, usize, usize);

struct Film {
    pane: Pane,
    cam: Camera,
    video: Option<(PathBuf, Option<Encoder>)>,
    next: Instant,
}

impl Film {
    fn frame(&mut self) -> Result<()> {
        let now = Instant::now();
        if self.next > now {
            std::thread::sleep(self.next - now);
        }
        self.next += Duration::from_secs_f64(1.0 / FPS as f64);
        let Some((path, enc)) = &mut self.video else { return Ok(()) };
        let view = self.pane.emulator().view();
        let (w, h, img) = self.cam.shoot(&view);
        if enc.is_none() {
            let size = format!("{w}x{h}");
            let child = Command::new("ffmpeg")
                .args(["-y", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", &size, "-r", &FPS.to_string(), "-i", "-"])
                .args(["-c:v", "libx264", "-preset", "veryfast", "-crf", "20", "-pix_fmt", "yuv420p", "-movflags", "+faststart"])
                .arg(&*path)
                .stdin(Stdio::piped())
                .spawn()?;
            *enc = Some((child, w, h));
        }
        if let Some((child, vw, vh)) = enc {
            if (*vw, *vh) == (w, h) {
                child.stdin.as_mut().unwrap().write_all(&img)?;
            }
        }
        Ok(())
    }

    fn film(&mut self, secs: f32) -> Result<()> {
        for _ in 0..(secs * FPS as f32).round() as u32 {
            self.frame()?;
        }
        Ok(())
    }

    fn find(&self, text: &str) -> Option<(usize, usize)> {
        let v = self.pane.emulator().view();
        v.lines.iter().enumerate().find_map(|(y, row)| {
            (0..row.len()).find_map(|x| {
                let s: String = row[x..].iter().filter(|c| c.ch != '\0').take(text.chars().count()).map(|c| c.ch).collect();
                (s == text).then_some((x, y))
            })
        })
    }
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let (mut size, mut out, mut video, mut px) = ((200u16, 50u16), PathBuf::from("."), None, 16.0);
    let parse_size = |s: &str| -> Result<(u16, u16)> {
        let (a, b) = s.split_once('x').context("size is WxH")?;
        Ok((a.parse()?, b.parse()?))
    };
    while let Some(a) = args.next() {
        let mut value = || args.next().with_context(|| format!("{a} needs a value"));
        match a.as_str() {
            "--size" => size = parse_size(&value()?)?,
            "--out" => out = value()?.into(),
            "--video" => video = Some(PathBuf::from(value()?)),
            "--px" => px = value()?.parse()?,
            "--" => break,
            _ => anyhow::bail!("unknown option {a}"),
        }
    }
    std::fs::create_dir_all(&out)?;
    let sng = std::env::var("SNG_BIN").unwrap_or_else(|_| "target/release/sng".into());
    let sng = std::fs::canonicalize(sng)?;
    let launch = Launch { argv: vec![sng.to_string_lossy().into()], cwd: std::env::current_dir()?, env: std::env::vars().collect(), cols: size.0, rows: size.1, scrollback: 0 };
    let pane = Pane::spawn(&launch, |_| {})?;
    let mut film = Film { pane, cam: Camera::new(px)?, video: video.map(|p| (p, None)), next: Instant::now() };
    for word in args {
        let (cmd, arg) = word.split_once(':').unwrap_or((&word, ""));
        match cmd {
            "wait" => film.film(arg.parse()?)?,
            "key" => film.pane.write(arg.as_bytes()),
            "esc" => film.pane.write(b"\x1b"),
            "enter" => film.pane.write(b"\r"),
            "prefix" => film.pane.write(b"\x02"),
            "move" | "click" => {
                let (x, y) = film.find(arg).with_context(|| format!("{arg:?} is not on screen:\n{}", film.pane.emulator().bottom_text().join("\n")))?;
                let (x, y) = (x + 1, y + 1);
                let s = if cmd == "move" { format!("\x1b[<35;{x};{y}M") } else { format!("\x1b[<0;{x};{y}M\x1b[<0;{x};{y}m") };
                film.pane.write(s.as_bytes());
            }
            "until" => {
                let start = Instant::now();
                while film.find(arg).is_none() {
                    anyhow::ensure!(start.elapsed() < Duration::from_secs(15), "{arg:?} never showed up:\n{}", film.pane.emulator().bottom_text().join("\n"));
                    film.frame()?;
                }
            }
            "size" => {
                let (w, h) = parse_size(arg)?;
                film.pane.resize(w, h);
            }
            "shot" => {
                let view = film.pane.emulator().view();
                save_png(&out.join(format!("{arg}.png")), &film.cam.shoot(&view))?;
            }
            _ => anyhow::bail!("unknown script word {word}"),
        }
    }
    if let Some((_, Some((mut child, ..)))) = film.video {
        drop(child.stdin.take());
        child.wait()?;
    }
    Ok(())
}
