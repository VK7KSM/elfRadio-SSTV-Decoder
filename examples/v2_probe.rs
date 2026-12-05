//! 调试：打印一段时间内每 10 ms 的平均频率和相干度
use elfradio_sstv_decoder::audio_converter::AudioConverter;
use elfradio_sstv_decoder::v2::{dsp::Demod, FS};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (x, _) = AudioConverter::load_and_resample(&a[1], FS).unwrap();
    let (t0, t1): (f64, f64) = (a[2].parse().unwrap(), a[3].parse().unwrap());
    let dm = Demod::new(&x, FS as f64);
    let mut t = t0;
    let mut line = String::new();
    while t < t1 {
        let (f, c) = dm.freq_coh(t, t + 0.01).unwrap_or((0.0, 0.0));
        line += &format!("{:5.0}/{:.2} ", f, c);
        t += 0.01;
        if ((t - t0) / 0.01).round() as i64 % 10 == 0 { println!("{:6.2}s {}", t - 0.1, line); line.clear(); }
    }
}
