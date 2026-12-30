import sys,re,collections
for f in sys.argv[1:]:
    t=open(f).read().splitlines(); scans=[]; cur=None
    for l in t:
        if re.search(r'SCAN \d+ asked',l): cur=dict(p=[],fail=collections.Counter(),up=0,again=0,down=0); scans.append(cur)
        m=re.search(r'Left \{ channel: (\d+).*down=(\d+) up=(\d+) again=(\d+) twice=(\d+) pages=(\d+) fail=(\d+)',l)
        if m and cur and int(m[2])+int(m[3])>0:
            cur['p'].append(int(m[6])); cur['fail'][int(m[7])]+=1; cur['down']+=int(m[2]); cur['up']+=int(m[3]); cur['again']+=int(m[4])
        m=re.search(r'scan home \((.*)\)',l)
        if m and cur: cur['end']=m[1]
        m=re.search(r'hole (\d+) ms',l)
        if m and cur: cur.setdefault('holes',[]).append(int(m[1]))
    for i,c in enumerate(scans):
        print(f.split('/')[-1],i+1,'pages min',min(c['p'],default=0),'last',c['p'][-1:],'fail',dict(c['fail']),'down',c['down'],'up',c['up'],'again',c['again'],'|',c.get('end'),'| longest holes',sorted(c.get('holes',[]))[-4:])
