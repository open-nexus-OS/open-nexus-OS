# Copyright 2026 Open Nexus OS Contributors
# SPDX-License-Identifier: Apache-2.0
#
# The stock side of `nx disk perf` (TASK-0318 P1): reads of the eMMC, one request at a time, past the
# page cache. Read-only. Run as root on the stock system: python3 -I stock_emmc_read.py
import os,mmap,time,random,sys
# read-only: long runs, short requests in a row, short requests anywhere (O_DIRECT, one at a time)
D='/dev/mmcblk2'; fd=os.open(D,os.O_RDONLY|os.O_DIRECT); size=os.lseek(fd,0,os.SEEK_END)
def run(req,secs,off):
    m=mmap.mmap(-1,req); v=[m]; n=0; t0=time.monotonic(); t=t0; lat=[]
    while t-t0<secs:
        os.preadv(fd,v,off(n)); u=time.monotonic(); lat.append(u-t); t=u; n+=1
    lat.sort(); return n*req/1024/(t-t0), lat[len(lat)//2]*1e6, lat[int(len(lat)*.99)]*1e6
random.seed(7); base=1<<30
for name,req,rnd in (('run',1<<20,0),('run512',512<<10,0),('next4k',4096,0),('jump4k',4096,1)):
    out=[]
    for r in range(3):
        start=base+r*(1<<30)
        f=(lambda n: random.randrange(size//4096-1)*4096) if rnd else (lambda n,s=start: s+n*req)
        out.append(run(req,2.0,f))
    out.sort(); k=out[1]; print(f'{name} kib_s={k[0]:.0f} p50_us={k[1]:.0f} p99_us={k[2]:.0f} all={[round(o[0]) for o in out]}')
