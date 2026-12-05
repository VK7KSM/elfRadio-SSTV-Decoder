//! 调试：按指定模式拟合后，打印偶数行、奇数行每 2 ms 的平均频率（看行内结构）
use elfradio_sstv_decoder::audio_converter::AudioConverter;
use elfradio_sstv_decoder::v2::{dsp::Demod, identify, modes, sync, FS};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (x, _) = AudioConverter::load_and_resample(&a[1], FS).unwrap();
    let want = &a[2];
    let dm = Demod::new(&x, FS as f64);
    let p = sync::detect(&dm, 0.0);
    let sp = modes::SPECS.iter().find(|s| s.name == want.as_str()).expect("模式名");
    let f = identify::fit_mode(&dm, sp, &p, 0.0, dm.dur(), 0.0).expect("拟合失败");
    println!("{} 同步 {} k {}..{} 周期 {:.3}ms", sp.name, f.inliers, f.k_min, f.k_max, f.b * 1e3);
    let nb = (sp.line_ms / 2.0) as usize;
    for parity in 0..2 {
        let mut acc = vec![0.0; nb];
        let mut cnt = vec![0usize; nb];
        let mut k = f.k_min;
        while k <= f.k_max {
            if (k - f.k_min) % 2 == parity {
                let t = f.t(k);
                for i in 0..nb {
                    if let Some(v) = dm.freq(t + i as f64 * 2e-3, t + (i + 1) as f64 * 2e-3) { acc[i] += v; cnt[i] += 1; }
                }
            }
            k += 1;
        }
        let line: Vec<String> = (0..nb).map(|i| format!("{:.0}", if cnt[i] > 0 { acc[i] / cnt[i] as f64 } else { 0.0 })).collect();
        println!("{}行：{}", if parity == 0 { "偶" } else { "奇" }, line.join(" "));
    }
}
