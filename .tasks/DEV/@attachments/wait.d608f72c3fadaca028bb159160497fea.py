# Merging -> Done waits per tasks folder for the 7 days before `end`.
import sys,glob,re,datetime as D,statistics as S
end=D.datetime.fromisoformat(sys.argv[1]); start=end-D.timedelta(days=7)
for root in sys.argv[2:]:
    w=[]
    for f in glob.glob(root+'/*/*.yml'):
        t=open(f,errors='ignore').read()
        since=None
        for m in re.finditer(r"^- at: '?([^'\n]+)'?\n((?:  .*\n)+)",t,re.M):
            at=D.datetime.fromisoformat(m[1].strip()); c=re.search(r"field: status\n(?:    old: .*\n)?    new: (\w+)",m[2])
            if not c: continue
            if c[1]=='Merging': since=since or at
            elif c[1]=='Done':
                if since and start<=at<end: w.append((at-since).total_seconds()/60)
                since=None
            else: since=None
    w.sort()
    if w: print(root.split('/')[-2],len(w),'median %.0f min'%S.median(w),'p90 %.0f'%w[int(.9*(len(w)-1))],'max %.0f'%w[-1])
