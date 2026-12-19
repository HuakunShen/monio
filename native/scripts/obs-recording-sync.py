#!/usr/bin/env python3
"""A/V offset from an OBS recording of the monio-obs-demo Browser Source (flash strip + 1 kHz click on the shared clock).
usage: obs-recording-sync.py rec.mov   (needs ffmpeg). Flash = white strip at the bottom of the 1280x720 source on a 1920x1080 canvas."""
import subprocess, sys, re, os, tempfile
import numpy as np
rec = sys.argv[1]; d = tempfile.mkdtemp(); sr = 48000
raw = os.path.join(d, "a.raw"); st = os.path.join(d, "y.txt")
subprocess.run(["ffmpeg","-v","error","-y","-i",rec,"-vn","-ac","1","-ar",str(sr),"-f","f32le",raw],check=True)
subprocess.run(["ffmpeg","-v","error","-y","-i",rec,"-an","-vf",f"crop=900:16:200:696,signalstats,metadata=print:key=lavfi.signalstats.YAVG:file={st}","-f","null","-"],check=True)
a = np.fromfile(raw, dtype="<f4"); env = np.convolve(np.abs(a), np.ones(96)/96, "same"); on = env > 0.2
cl = []
for i in range(1, len(on)):
    if on[i] and not on[i-1] and (not cl or i-cl[-1] > sr*0.3): cl.append(i)
ct = [i/sr for i in cl]; V = []; t = None
for line in open(st):
    m = re.search(r"pts_time:([\d.]+)", line)
    if m: t = float(m.group(1))
    m = re.search(r"YAVG=([\d.]+)", line)
    if m: V.append((t, float(m.group(1))))
ys = [y for _, y in V]; thr = min(ys) + (max(ys)-min(ys))*0.5
fl = [V[i][0] for i in range(1, len(V)) if V[i][1] > thr and V[i-1][1] <= thr]
off = sorted((c - min(fl, key=lambda x: abs(x-c)))*1000 for c in ct if fl and abs(min(fl, key=lambda x: abs(x-c))-c) < .5)
print(f"flashes {len(fl)} clicks {len(ct)} pairs {len(off)}")
if off: print("audio-minus-video ms: min %.0f median %.0f max %.0f" % (off[0], off[len(off)//2], off[-1]))
