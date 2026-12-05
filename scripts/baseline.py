# 批量跑解码器，记录每个文件认出的模式、用时、是否出图。
# 用法：python scripts/baseline.py <解码器exe> <输出目录> <音频文件或目录...>
import csv, os, re, subprocess, sys, time

exe, outdir = sys.argv[1], sys.argv[2]
files = []
for a in sys.argv[3:]:
    if os.path.isdir(a):
        files += [os.path.join(a, f) for f in sorted(os.listdir(a))
                  if f.lower().endswith(('.wav', '.mp3', '.ogg', '.flac'))]
    else:
        files.append(a)
os.makedirs(outdir, exist_ok=True)

rows = []
for f in files:
    name = os.path.splitext(os.path.basename(f))[0]
    png = os.path.join(outdir, name + '.png')
    t0 = time.time()
    try:
        p = subprocess.run([exe, f, '-o', png], capture_output=True, timeout=180)
        out = (p.stdout + p.stderr).decode('utf-8', 'replace')
        rc = p.returncode
    except subprocess.TimeoutExpired:
        out, rc = '超时', -1
    dt = time.time() - t0
    m = (re.search(r'检测模式: (\w+)', out) or re.search(r'成功识别模式: (\w+)', out))
    mode = m.group(1) if m else ''
    rows.append([os.path.basename(f), mode, f'{dt:.2f}', 'Y' if os.path.exists(png) else '', rc])
    with open(os.path.join(outdir, name + '.log'), 'w', encoding='utf-8') as lf:
        lf.write(out)
    print(f'{os.path.basename(f)}\t{mode or "-"}\t{dt:.2f}s', flush=True)

with open(os.path.join(outdir, 'result.csv'), 'w', newline='', encoding='utf-8-sig') as cf:
    w = csv.writer(cf)
    w.writerow(['文件', '认出的模式', '用时秒', '出图', '退出码'])
    w.writerows(rows)
