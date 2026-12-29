//! Renders only the core, for tuning it.
use sng::client::top::hole::Hole;
use sng::gfx::pixels::{tone, Pixels};

fn main() {
    let a: Vec<f32> = std::env::args().skip(2).map(|s| s.parse().unwrap()).collect();
    let (w, h, energy, hot) = (a[0] as usize, a[1] as usize, a[2], a[3]);
    let start = std::time::Instant::now();
    let hole = Hole::new(w, h);
    let built = start.elapsed();
    let mut p = Pixels::default();
    p.resize(w, h);
    let start = std::time::Instant::now();
    for i in 0..20 {
        p.clear([0.008, 0.012, 0.03]);
        hole.draw(&mut p, 3.0 + i as f32 / 30.0, energy, hot, [0.4, 0.9, 1.0]);
        p.bloom(0.35, 0.9);
    }
    eprintln!("traced in {built:?}, frame {:?}", start.elapsed() / 20);
    let s = 8;
    let mut img = Vec::with_capacity(w * h * s * s * 3);
    for y in 0..h * s {
        for x in 0..w * s {
            let (r, g, b) = tone(p.data[(y / s) * w + x / s]);
            img.extend([r, g, b]);
        }
    }
    let mut e = png::Encoder::new(std::fs::File::create(std::env::args().nth(1).unwrap()).unwrap(), (w * s) as u32, (h * s) as u32);
    e.set_color(png::ColorType::Rgb);
    e.write_header().unwrap().write_image_data(&img).unwrap();
}
