//! 流式解码的 CPU 占用：v2_cpu [--noise 秒] [--chunk 毫秒] [录音...]
//!
//! 把录音（接成一条，中间夹 5 秒白噪声）或者一段白噪声按 chunk（默认 200 ms，和 sstv-node 收到的帧一样）喂给
//! StreamDecoder，统计每秒音频要花多少 CPU 秒（= 实时接收时一个频道占几个核），按部分列出来。
//! 定稿和补漏在后台线程里跑，用时也算进去。
use elfradio_sstv_decoder::audio_converter::AudioConverter;
use elfradio_sstv_decoder::v2::stream::{StreamDecoder, PROF_NAMES};
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mut noise, mut chunk_ms, mut files) = (0.0f64, 200usize, Vec::new());
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--noise" => { noise = args[i + 1].parse().unwrap(); i += 2; }
            "--chunk" => { chunk_ms = args[i + 1].parse().unwrap(); i += 2; }
            f => { files.push(f.to_string()); i += 1; }
        }
    }
    let fs = 12000.0;
    let mut seed: u64 = 0x9E3779B97F4A7C15;
    let mut gauss = move |a: f32| -> f32 {
        seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17;
        let u1 = ((seed >> 11) as f64 + 1.0) / (1u64 << 53) as f64;
        seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17;
        let u2 = (seed >> 11) as f64 / (1u64 << 53) as f64;
        ((-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()) as f32 * a
    };
    let mut x: Vec<f32> = Vec::new();
    for f in &files {
        let (a, _) = AudioConverter::load_and_resample(f, 12000).unwrap_or_else(|e| panic!("{f}: {e}"));
        x.extend(a);
        for _ in 0..(5.0 * fs) as usize { x.push(gauss(0.05)); }
    }
    for _ in 0..(noise * fs) as usize { x.push(gauss(0.3)); }
    let secs = x.len() as f64 / fs;
    let mut d = StreamDecoder::new();
    let n = chunk_ms * 12;
    let t = Instant::now();
    let mut imgs = 0;
    for c in x.chunks(n) {
        for e in d.push(c) { if matches!(e, elfradio_sstv_decoder::v2::stream::Event::Finished { .. }) { imgs += 1; } }
    }
    for e in d.flush() { if matches!(e, elfradio_sstv_decoder::v2::stream::Event::Finished { .. }) { imgs += 1; } }
    let wall = t.elapsed().as_secs_f64();
    let total: f64 = d.prof.iter().sum();
    println!("音频 {:.0} 秒，定稿 {} 张，主线程墙钟 {:.2} 秒；各部分合计 {:.2} CPU 秒 = 实时一个频道 {:.2}% 个核",
             secs, imgs, wall, total, total / secs * 100.0);
    for (k, v) in PROF_NAMES.iter().zip(d.prof.iter()) {
        println!("  {k:<4} {:>7.3} 秒  {:>6.3}%", v, v / secs * 100.0);
    }
}
