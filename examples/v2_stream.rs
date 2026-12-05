//! 流式解码回放测试：v2_stream <文件或目录...> -o <输出目录> [--concat] [--chunk 毫秒]
//!
//! 把录音按 chunk（默认 100 ms）一块块喂给 StreamDecoder，模拟实时接收。每张图输出：
//! - <名字>_<编号>_live.png：实时层逐行画出的预览
//! - <名字>_<编号>_final.png：定稿
//! stream.csv 里记每张图：模式、锁定花了多久（从图像开始到 Started）、预览行数、结束原因、定稿结果。
//! --concat：所有文件接成一条流，中间夹 5 秒白噪声（模拟一个频道全天开着）。

use elfradio_sstv_decoder::audio_converter::AudioConverter;
use elfradio_sstv_decoder::v2::{self, stream::{Event, StreamDecoder}};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Default)]
struct Rec {
    live_mode: String,
    via_vis: bool,
    t_img: f64,
    t_started: f64,
    first_rows_at: f64,
    rows: u32,
    width: u32,
    height: u32,
    rgb: Vec<u8>,
    end: String,
    resumed: u32,
    final_mode: String,
    final_rows: u32,
    final_at: f64,
    live: bool,
    audio_s: f64,
    abandoned: String,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut inputs = Vec::new();
    let mut outdir = PathBuf::from("v2_stream_out");
    let mut concat = false;
    let mut chunk_ms = 100usize;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-o" => { outdir = PathBuf::from(&args[i + 1]); i += 2; continue; }
            "--concat" => { concat = true; i += 1; continue; }
            "--chunk" => { chunk_ms = args[i + 1].parse().unwrap(); i += 2; continue; }
            _ => {}
        }
        let p = PathBuf::from(&args[i]);
        if p.is_dir() {
            let mut v: Vec<PathBuf> = std::fs::read_dir(&p).unwrap().filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| matches!(p.extension().and_then(|e| e.to_str()).map(|e| e.to_lowercase()).as_deref(),
                                     Some("wav" | "mp3" | "ogg" | "flac")))
                .collect();
            v.sort();
            inputs.extend(v);
        } else {
            inputs.push(p);
        }
        i += 1;
    }
    std::fs::create_dir_all(&outdir).unwrap();
    let mut csv = std::fs::File::create(outdir.join("stream.csv")).unwrap();
    writeln!(csv, "\u{feff}文件,图,预览模式,VIS,图像开始s,锁定延迟s,首行延迟s,预览行数,结束,续画,定稿模式,定稿行数,定稿延迟s,补漏,录音s,放弃").unwrap();

    let mut groups: Vec<(String, Vec<PathBuf>)> = Vec::new();
    if concat {
        groups.push(("concat".into(), inputs.clone()));
    } else {
        for f in &inputs { groups.push((Path::new(f).file_stem().unwrap().to_string_lossy().to_string(), vec![f.clone()])); }
    }
    let mut seed: u32 = 12345;
    for (stem, files) in groups {
        let mut x: Vec<f32> = Vec::new();
        for f in &files {
            match AudioConverter::load_and_resample(f, v2::FS) {
                Ok((a, _)) => {
                    if concat {
                        // 5 秒弱白噪声隔开
                        for _ in 0..5 * v2::FS { seed = seed.wrapping_mul(1664525).wrapping_add(1013904223); x.push(((seed >> 8) as f32 / 16777216.0 - 0.5) * 0.02); }
                        eprintln!("{:>8.1}s  {}", x.len() as f64 / v2::FS as f64, f.display());
                    }
                    let peak = a.iter().fold(0f32, |m, v| m.max(v.abs())).max(1e-6);
                    x.extend(a.iter().map(|v| v / peak * 0.9));
                }
                Err(e) => println!("{}\t读取失败: {}", f.display(), e),
            }
        }
        if x.is_empty() { continue; }
        let dur = x.len() as f64 / v2::FS as f64;
        let mut sd = StreamDecoder::new();
        let mut recs: BTreeMap<u64, Rec> = BTreeMap::new();
        let t0 = Instant::now();
        let n = v2::FS as usize * chunk_ms / 1000;
        let mut handle = |ev: Vec<Event>, now: f64, recs: &mut BTreeMap<u64, Rec>| {
            for e in ev {
                match e {
                    Event::Started { img, spec, via_vis, t } => {
                        let r = recs.entry(img).or_default();
                        r.live_mode = spec.name.into(); r.via_vis = via_vis; r.t_img = t; r.t_started = now;
                        r.width = spec.width; r.height = spec.height; r.rgb = vec![0; (spec.width * spec.height * 3) as usize];
                        r.live = true;
                    }
                    Event::Rows { img, row0, nrows, width, rgb } => {
                        let r = recs.entry(img).or_default();
                        if r.first_rows_at == 0.0 { r.first_rows_at = now; }
                        let a = (row0 * width * 3) as usize;
                        let b = (a + rgb.len()).min(r.rgb.len());
                        if a < b { r.rgb[a..b].copy_from_slice(&rgb[..b - a]); }
                        r.rows = r.rows.max(row0 + nrows);
                    }
                    Event::Resumed { img } => { recs.entry(img).or_default().resumed += 1; }
                    Event::Ended { img, reason, .. } => { recs.entry(img).or_default().end = format!("{:?}", reason); }
                    Event::Finished { img, live, decoded, audio, .. } => {
                        let r = recs.entry(img).or_default();
                        r.final_mode = decoded.spec.name.into(); r.final_rows = decoded.rows; r.final_at = now; r.live = live;
                        r.audio_s = audio.len() as f64 / v2::FS as f64;
                        if !live { r.t_img = decoded.t_start; }
                        let png = outdir.join(format!("{}_{}_final.png", stem, img));
                        image::save_buffer(&png, &decoded.image.rgb, decoded.image.width, decoded.image.height, image::ColorType::Rgb8).unwrap();
                    }
                    Event::Abandoned { img, dup_of } => {
                        recs.entry(img).or_default().abandoned = match dup_of { Some(o) => format!("同图{}", o), None => "解不出".into() };
                    }
                }
            }
        };
        for (k, c) in x.chunks(n).enumerate() {
            let ev = sd.push(c);
            handle(ev, ((k + 1) * n) as f64 / v2::FS as f64, &mut recs);
        }
        let ev = sd.flush();
        handle(ev, dur, &mut recs);
        let ms = t0.elapsed().as_millis();
        let mut line = format!("{}\t{:.0}s 音频，用时 {}ms（{:.1}%）", stem, dur, ms, ms as f64 / 10.0 / dur);
        for (img, r) in &recs {
            if r.live && r.height > 0 {
                let png = outdir.join(format!("{}_{}_live.png", stem, img));
                image::save_buffer(&png, &r.rgb, r.width, r.height, image::ColorType::Rgb8).unwrap();
            }
            line += &format!("\n   #{} 预览 {}{} 锁定 +{:.1}s 行 {} {} | 定稿 {} {} 行{}{}", img,
                             if r.live_mode.is_empty() { "-" } else { &r.live_mode }, if r.via_vis { "(VIS)" } else { "" },
                             r.t_started - r.t_img, r.rows, r.end, if r.final_mode.is_empty() { "-" } else { &r.final_mode },
                             r.final_rows, if r.live { "" } else { "（补漏）" },
                             if r.abandoned.is_empty() { String::new() } else { format!(" 放弃:{}", r.abandoned) });
            writeln!(csv, "{},{},{},{},{:.1},{:.1},{:.1},{},{},{},{},{},{:.1},{},{:.1},{}", stem, img, r.live_mode, if r.via_vis { "是" } else { "" },
                     r.t_img, if r.live_mode.is_empty() { 0.0 } else { r.t_started - r.t_img },
                     if r.first_rows_at > 0.0 { r.first_rows_at - r.t_img } else { 0.0 }, r.rows, r.end, r.resumed,
                     r.final_mode, r.final_rows, if r.final_at > 0.0 { r.final_at - r.t_img } else { 0.0 },
                     if r.live { "" } else { "是" }, r.audio_s, r.abandoned).unwrap();
        }
        println!("{}", line);
    }
}
