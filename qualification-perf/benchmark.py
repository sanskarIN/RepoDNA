import ctypes, hashlib, itertools, json, os, pathlib, platform, statistics, subprocess, sys, time
from ctypes import wintypes
P = pathlib.Path(__file__).resolve().parent
def sha(p):
    with open(p,'rb') as f: return hashlib.file_digest(f,'sha256').hexdigest()
def write_once(p, data):
    with open(p,'x',encoding='utf-8') as f: json.dump(data,f,indent=2,ensure_ascii=True)
def fixture():
    for count in (10000,100000):
        p=P/f'fixture-{count}'
        p.mkdir()
        total=0; categories={}
        rng=20261215
        for i in range(count):
            rng=(1664525*rng+1013904223)&0xffffffff
            folder=p/f'area{i//10000:02}'/f'package{i//100%100:02}'
            if i%100==0: folder.mkdir(parents=True,exist_ok=True)
            k=i%10; repeat=1+(rng%12)
            if k < 3: ext, b='rs',f'pub fn value_{i}() -> i32 {{ {i%991} }}\n'+('// bench\n'*repeat)
            elif k < 6: ext,b='py',f'def value_{i}():\n    return {i%991}\n'+('# bench\n'*repeat)
            elif k < 8: ext,b='js',f'export function value{i}() {{ return {i%991}; }}\n'+('// bench\n'*repeat)
            elif k == 8: ext,b='md',f'# Fixture {i}\n'+('Generated benchmark content.\n'*repeat)
            else: ext,b='bin',bytes([0])+bytes([rng&255])*(64+repeat*13)
            if isinstance(b,str): b=b.encode('utf-8')
            (folder/f'item{i:06}.{ext}').write_bytes(b)
            total+=len(b)
            categories[ext]=categories.get(ext,0)+1
        write_once(P/f'fixture-{count}.json',dict(seed=20261215,files=count,total_bytes=total,by_extension=categories))
        print('FIXTURE',count,total,categories,flush=True)
class MemoryStatus(ctypes.Structure):
    _fields_=[('n',wintypes.DWORD),('load',wintypes.DWORD)]+[(k,ctypes.c_ulonglong) for k in ('total','avail','totalpage','availpage','totalvirtual','availvirtual','extended')]
class M(ctypes.Structure):
    _fields_=[('cb',wintypes.DWORD),('pf',wintypes.DWORD)]+[(k,ctypes.c_size_t) for k in ('peak','ws','qpp','qp','qnp','qn','pfu','pfp','private')]
getmem=ctypes.WinDLL('psapi',use_last_error=True).GetProcessMemoryInfo
getmem.argtypes=[wintypes.HANDLE,ctypes.POINTER(M),wintypes.DWORD]; getmem.restype=wintypes.BOOL
def free():
    s=MemoryStatus();s.n=ctypes.sizeof(s)
    if not ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(s)): raise OSError('Cannot measure available physical RAM')
    return s.avail
def trial(exe, name, count):
    available=free()
    if available < 1500*1024**2: raise RuntimeError(f'Physical RAM gate: {available//1024**2} MiB available (<1500)')
    procargs=[str(exe),'analyze',str(P/f'fixture-{count}'),'--profile','quick','--format','json','--no-store','--no-cache','--no-user-config','--no-project-config','--reproducible','--quiet','--threads','4']
    env=os.environ.copy();env['SOURCE_DATE_EPOCH']='1765824000';env['NO_COLOR']='1'
    out=P/f'{count}-{name}.json'; err=P/f'{count}-{name}.stderr.txt'
    start=time.perf_counter(); peak=0
    with open(out,'xb') as of,open(err,'xb') as ef:
        proc=subprocess.Popen(procargs,stdout=of,stderr=ef,env=env,creationflags=subprocess.CREATE_NO_WINDOW)
        try:
            while proc.poll() is None:
                m=M();m.cb=ctypes.sizeof(m)
                if getmem(int(proc._handle),ctypes.byref(m),m.cb): peak=max(peak,m.peak)
                if time.perf_counter()-start>220: raise TimeoutError(name)
                time.sleep(.012)
        finally:
            if proc.poll() is None: proc.kill()
            proc.wait()
    elapsed=time.perf_counter()-start
    if proc.returncode or err.stat().st_size: raise RuntimeError(f'{name}: rc={proc.returncode}, stderr bytes={err.stat().st_size}')
    t=json.loads(out.read_bytes()); struct=t['structure']; files=struct['files']
    if struct['totalFiles']!=count or len(files)!=count: raise RuntimeError(f'{name}: unexpected file inventory')
    if t['analysisMetadata']['privacy']['networkUsed']: raise RuntimeError(f'{name}: unexpected network use')
    comparable={k:t[k] for k in ('structure','languages','metrics','dependencies')}
    h=hashlib.sha256(json.dumps(comparable,sort_keys=True,separators=(',',':')).encode()).hexdigest()
    row=dict(name=name,elapsed_s=elapsed,peak_working_set_bytes=peak,files=len(files),total_bytes=struct['totalBytes'],skipped=sum(f.get('skipped') is not None for f in files),json_bytes=out.stat().st_size,deterministic_digest=h,available_before=available)
    print(json.dumps(row),flush=True)
    return row
def bench(base,cand):
    base,cand=map(pathlib.Path,(base,cand))
    tools={'base':base,'candidate':cand}
    sizes=(10000,100000)
    allrows=[]
    for count in sizes:
        for arm in tools: trial(tools[arm],f'{arm}-warmup',count)
        rows=[]
        for rep,order in enumerate((('base','candidate'),('candidate','base'),('base','candidate')),1):
            for arm in order:
                rows.append(dict(arm=arm,repetition=rep,**trial(tools[arm],f'{arm}-run{rep}',count)))
        if len({r['deterministic_digest'] for r in rows})!=1: raise RuntimeError(f'{count}: per-file/metric parity broken')
        metrics={}
        for arm in tools:
            sub=[r for r in rows if r['arm']==arm]
            metrics[arm]={k:dict(median=statistics.median(r[k] for r in sub),minimum=min(r[k] for r in sub),maximum=max(r[k] for r in sub)) for k in ('elapsed_s','peak_working_set_bytes')}
        allrows.append(dict(size=count,rows=rows,summary=metrics))
        write_once(P/f'benchmark-{count}.json',dict(binaries={n:sha(e) for n,e in tools.items()},platform=platform.platform(),cpu=os.environ.get('PROCESSOR_IDENTIFIER'),logical_cpus=os.cpu_count(),run='warm disk cache, quick, four workers, no project or user config or disk cache, output redirected, whole invocation',sizes=allrows))
if sys.argv[1:] == ['fixture']: fixture()
else: bench(*sys.argv[1:3])
