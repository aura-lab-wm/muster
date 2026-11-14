import sys
def h2r(h): h=h.lstrip('#'); return tuple(int(h[i:i+2],16) for i in (0,2,4))
def r2h(r): return '#%02x%02x%02x'%tuple(max(0,min(255,round(c))) for c in r)
def lin(c):
    c/=255; return c/12.92 if c<=0.04045 else ((c+0.055)/1.055)**2.4
def lum(h):
    r,g,b=h2r(h); return 0.2126*lin(r)+0.7152*lin(g)+0.0722*lin(b)
def cr(a,b):
    la,lb=lum(a),lum(b); 
    if la<lb: la,lb=lb,la
    return (la+0.05)/(lb+0.05)
def mix(a,b,t):
    ra,rb=h2r(a),h2r(b); return r2h(tuple(ra[i]*(1-t)+rb[i]*t for i in range(3)))
# xterm-256 palette
def xterm256():
    base=[(0,0,0),(205,0,0),(0,205,0),(205,205,0),(0,0,238),(205,0,205),(0,205,205),(229,229,229),(127,127,127),(255,0,0),(0,255,0),(255,255,0),(92,92,255),(255,0,255),(0,255,255),(255,255,255)]
    lv=[0,95,135,175,215,255]
    cube=[(lv[r],lv[g],lv[b]) for r in range(6) for g in range(6) for b in range(6)]
    grey=[(8+10*i,)*3 for i in range(24)]
    return base+cube+grey
X=xterm256()
def nearest256(h, lo=16):
    r,g,b=h2r(h); best=None
    for i in range(lo,256):
        x=X[i]; d=(x[0]-r)**2*0.30+(x[1]-g)**2*0.59+(x[2]-b)**2*0.11
        if best is None or d<best[0]: best=(d,i)
    return best[1]
def x2h(i): return r2h(X[i])
if __name__=='__main__':
    darks={'tokyonight':'#1a1b26','black':'#000000','vscode':'#1e1e1e','solarized-dark':'#002b36','gruvbox-dark':'#282828'}
    lights={'white':'#ffffff','paper':'#fafafa','solarized-light':'#fdf6e3','tokyo-day':'#e1e2e7','github':'#f6f8fa'}
    dark={'text':'#c8cedf','muted':'#8e96b0','faint':'#5b6379','accent(plan)':'#7aa8ff','warn':'#e6b450','bad':'#ff7b88','ok':'#7fd88f','syn.kw':'#b9a5f5','syn.str':'#9ccfa0','syn.num':'#e0a878','syn.fn':'#8fb8f0','syn.type':'#7fc8c8','syn.comment':'#6b7390'}
    light={'text':'#2a2f3d','muted':'#5a6173','faint':'#9aa0ae','accent(plan)':'#1f56c8','warn':'#8a5200','bad':'#bf2a3c','ok':'#1c7436','syn.kw':'#6a41c4','syn.str':'#1f6f43','syn.num':'#9a4b12','syn.fn':'#1f56c8','syn.type':'#0f6f78','syn.comment':'#7a8090'}
    for name,pal,bgs in (('DARK',dark,darks),('LIGHT',light,lights)):
        print(name); print('%-14s %-8s '%('token','hex')+' '.join('%-15s'%k for k in bgs)+' x256')
        for k,v in pal.items():
            print('%-14s %-8s '%(k,v)+' '.join('%-15s'%('%.2f'%cr(v,b)) for b in bgs.values())+' %d(%s)'%(nearest256(v),x2h(nearest256(v))))
        print()
