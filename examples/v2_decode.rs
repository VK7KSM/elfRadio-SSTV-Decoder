//! v2 解码命令行：v2_decode <文件或目录...> -o <输出目录>
//! 每个文件输出 <名字>.png（第二张起 <名字>_2.png …），并在输出目录写 result.csv。

use elfradio_sstv_decoder::audio_converter::AudioConverter;
use elfradio_sstv_decoder::v2;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut inputs = Vec::new();
    let mut outdir = PathBuf::from("v2_out");
    let mut i = 0;
    while i < args.len() {
        if args[i] == "-o" && i + 1 < args.len() { outdir = PathBuf::from(&args[i + 1]); i += 2; continue; }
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
    let mut csv = std::fs::File::create(outdir.join("result.csv")).unwrap();
    writeln!(csv, "\u{feff}文件,序号,模式,依据,分数,覆盖,结构,行数,不完整,时钟ppm,频偏Hz,开始秒,用时ms").unwrap();
    for f in inputs {
        let name = f.file_name().unwrap().to_string_lossy().to_string();
        let stem = Path::new(&name).file_stem().unwrap().to_string_lossy().to_string();
        let t0 = Instant::now();
        let x = match AudioConverter::load_and_resample(&f, v2::FS) {
            Ok((x, _)) => x,
            Err(e) => { println!("{}\t读取失败: {}", name, e); continue; }
        };
        let t_load = t0.elapsed().as_millis();
        let res = v2::decode(&x, v2::FS as f64);
        let ms = t0.elapsed().as_millis();
        if res.is_empty() {
            println!("{}\t-\t{}ms", name, ms);
            writeln!(csv, "{},0,,,,,,,,,,,{}", name, ms).unwrap();
        }
        let mut line = format!("{}", name);
        for (k, d) in res.iter().enumerate() {
            let png = if k == 0 { outdir.join(format!("{}.png", stem)) } else { outdir.join(format!("{}_{}.png", stem, k + 1)) };
            image::save_buffer(&png, &d.image.rgb, d.image.width, d.image.height, image::ColorType::Rgb8).unwrap();
            line += &format!("\t{}{} {:.2} {}/{}{}", d.spec.name, if d.via_vis { "(VIS)" } else { "" }, d.score,
                             d.rows, d.spec.height, if d.partial { " 不完整" } else { "" });
            writeln!(csv, "{},{},{},{},{:.3},{:.2},{:.2},{},{},{:.0},{:.0},{:.1},{}", name, k + 1, d.spec.name,
                     if d.via_vis { "VIS" } else { "结构" }, d.score, d.coverage, d.structure, d.rows,
                     if d.partial { "是" } else { "" }, d.skew_ppm, d.df, d.t_start, ms).unwrap();
        }
        if !res.is_empty() { println!("{}\t{}ms（读取 {}ms）", line, ms, t_load); }
    }
}
