# Black volcanic rock lit from low left: folded slabs, cracks, loose grit, a few mica glints.
import numpy as np
from PIL import Image, ImageFilter
R=np.random.default_rng(7); W,H=2400,1500
def blur(a,s):
    r=int(3*s)+1; k=np.exp(-.5*(np.arange(-r,r+1)/s)**2); k/=k.sum(); n=a.shape
    fy,fx=n[0]+2*r,n[1]+2*r; p=np.pad(a,r,mode='edge'); F=np.fft.rfft2(p)
    y=np.fft.fftfreq(fy)[:,None]; x=np.fft.rfftfreq(fx)[None]; F*=np.exp(-2*(np.pi*s)**2*(x*x+y*y))
    return np.fft.irfft2(F,s=(fy,fx))[r:r+n[0],r:r+n[1]]
def noise(cx,cy):
    g=R.random((cy+3,cx+3)); a=Image.fromarray((g*65535).astype('uint16')).convert('F')
    a=a.resize((int(W*(cx+3)/cx),int(H*(cy+3)/cy)),Image.BICUBIC); return np.asarray(a)[:H,:W]/65535
def fbm(c,o,p=.5,ridge=False):
    s=0;t=0;a=1
    for k in range(o):
        n=noise(int(c*1.6*2**k),int(c*2**k)); n=1-abs(2*n-1) if ridge else n; s=s+a*n; t+=a; a*=p
    return s/t
def warp(f,dx,dy):
    y,x=np.mgrid[0:H,0:W]; return f[np.clip(y+dy,0,H-1).astype(int),np.clip(x+dx,0,W-1).astype(int)]
w1,w2=fbm(3,4)-.5,fbm(3,4)-.5
slab=warp(fbm(3,7,.52,True),w1*620,w2*420); fold=warp(fbm(2,3),w2*500,w1*500)
layers=np.abs(((fold*9+slab*1.6)%1)-.5)*2
h=slab*1.25+fold*1.3+layers**3*.11+fbm(60,4,.6)*.07
gy,gx=np.gradient(h*210); nz=1/np.sqrt(gx*gx+gy*gy+1); L=np.array([-.62,-.5,.6]); L/=np.linalg.norm(L)
lit=np.clip((-gx*L[0]-gy*L[1]+L[2])*nz,0,None)
cav=h-blur(h,26)
grit=R.random((H,W)); grit=blur(grit,.7)
v=lit**1.5*.30*np.clip(1+cav*5,.25,1.7)+(grit-.5)*.10*(lit+.15)
y,x=np.mgrid[0:H,0:W]; v*=np.clip(1.25-.55*(y/H)-.25*(x/W),.35,1.3)
sp=(R.random((H,W))>.99985)*lit; v+=blur(sp,.8)*1.6
v=np.clip(v,0,1)**.95; a=((v*235+6)*.62+R.normal(0,.6,(H,W))).clip(0,255)[230:1430,330:2250]
im=Image.fromarray(a.astype('uint8')); im.save('stone.png'); im.save('stone.jpg',quality=74)
print(a.mean().round(1),np.percentile(a,[5,50,95,99.5]).round())
