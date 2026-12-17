import subprocess,time,os,sys,statistics,shutil
def run(b,n=15):
    ts=[];rss=[]
    for i in range(n):
        d=f"/Users/hk/.xross-tmp/cs-{os.getpid()}-{i}"; shutil.rmtree(d,ignore_errors=True)
        t=time.perf_counter()
        p=subprocess.Popen([b,"--runtime-dir",d,"--synthetic"],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
        while not os.path.exists(d+"/host.sock"):
            time.sleep(0.001)
        ts.append((time.perf_counter()-t)*1000)
        time.sleep(0.3)
        r=subprocess.run(["ps","-o","rss=","-p",str(p.pid)],capture_output=True,text=True).stdout.strip()
        rss.append(int(r)/1024)
        p.terminate(); p.wait(); shutil.rmtree(d,ignore_errors=True)
    ts.sort(); return f"cold start to socket: p50 {ts[len(ts)//2]:.1f} ms, p95 {ts[int(len(ts)*.95)-1]:.1f} ms; idle RSS median {statistics.median(rss):.2f} MiB (n={n})"
for b in sys.argv[1:]: print(os.path.basename(b),run(b))
