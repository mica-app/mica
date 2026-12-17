# The calm score: felt piano, warm strings, deep soft swells. Pure tones only: no noise, no distortion.
import numpy as np, wave
R=44100;L=28.;N=int(L*R);T=np.arange(N)/R;dry=np.zeros((N,2));wet=np.zeros((N,2));rng=np.random.default_rng(3)
hz=lambda m:440*2**((m-69)/12)
def put(x,t,g,pan=0,send=.5):
    i=int(t*R);n=min(len(x),N-i);x=x[:n]*g
    if x.ndim==1:x=np.stack([x*np.cos((pan+1)*np.pi/4),x*np.sin((pan+1)*np.pi/4)],1)*1.3
    dry[i:i+n]+=x;wet[i:i+n]+=x*send
def piano(m,d=3.2,b=1.):
    t=np.arange(int(d*R))/R;f=hz(m);x=sum(np.sin(2*np.pi*f*h*(1+.0003*h*h)*t)*a*np.exp(-t*(1.1+.9*h))for h,a in((1,1),(2,.42*b),(3,.16*b),(4,.07*b),(5,.03*b)))
    return x*np.minimum(t/.007,1)*np.clip((d-t)/.2,0,1)
def strings(m,d,a=.9,r=1.,b=1.):
    t=np.arange(int(d*R))/R;o=[]
    for s in(-1,1):o.append(sum(np.sin(2*np.pi*hz(m)*h*(1+s*c*.0022)*t+rng.random()*6.28+.5*np.sin(2*np.pi*4.6*t+c))*g for h,g in((1,1),(2,.34*b),(3,.15*b),(4,.06*b))for c in(.4,1.,1.7))/3)
    return np.stack(o,1)*(np.sin(np.pi/2*np.clip(t/a,0,1))**2*np.sin(np.pi/2*np.clip((d-t)/r,0,1))**2)[:,None]
def deep(d=3.,f0=48,g=1):
    t=np.arange(int(d*R))/R;f=f0+46*np.exp(-t*13);return (np.sin(2*np.pi*np.cumsum(f)/R)+.22*np.sin(4*np.pi*np.cumsum(f)/R))*np.exp(-t*2.2)*np.minimum(t/.008,1)*g
pulse=lambda:deep(.5,52)*np.exp(-np.arange(int(.5*R))/R*5)
for m,g in((38,.2),(50,.16),(57,.11)):put(strings(m,6.2,1.6,.35),0,g)
for t,m in((.15,74),(1.1,69),(1.6,77),(2.15,76),(2.65,81)):put(piano(m,3.5,.6),t,.15,(-1)**m*.35,1.1)
for t in(.05,1.1,2.15):put(deep(2.4,46),t,.22)
for m in(50,57,62,65,69):put(strings(m,2.95,2.6,.08,1.3),3,.10)
for i,t in enumerate(np.arange(3,5.9,.25)):put(piano([62,65,69,74,77,74,69,65,69,74,77,81][i],1.6,.8),t,.06+.012*i,(-1)**i*.4,.9)
for t in(3,4,5,5.5):put(pulse(),t,.3)
put(deep(4.5,40),6,.62);[put(strings(m,2.6,.03,1.6,1.2),6,.10)for m in(50,57,62,66,69,74)];[put(piano(m,4),6,.13,0,1)for m in(50,62,69,74)]
for i,t in enumerate((6.42,6.7,6.94,7.18)):put(piano(74+[0,4,7,12][i],2,.6),t,.11,(-1)**i*.4,1.1)
CH=[[50,57,62,66],[47,54,62,66],[43,55,59,62],[45,57,61,64]]
for k in range(8):
    t=8+2*k
    if t>=23:break
    c=CH[k%4];up=12 if k>=5 else 0;d=min(2.5,23.3-t)
    for m in c:put(strings(m,d,.35,.6,1.3 if up else 1),t,.085)
    if up:[put(strings(m+12,d,.35,.6),t,.05)for m in c[1:]]
    put(deep(1.8,hz(c[0]-12)),t,.30)
    for j,s in enumerate((0,.5,1,1.5)if not up else np.arange(0,2,.25)):
        if t+s<23:put(piano([c[1],c[2],c[3],c[2]+12,c[3],c[2],c[1]+12,c[3]+12][j]+12,2.2,.75),t+s,.135 if j==0 else .095,(-1)**j*.35,.9)
    for s in(0,1):put(pulse(),t+s,.26)
for t,m,d in((18,78,1),(19,81,1),(20,83,1),(21,85,1),(22,86,1.2)):put(strings(m-12,d+.4,.2,.5),t,.10);put(piano(m,2.5),t,.12,.1,1)
put(deep(4.6,37),23,.6);[put(strings(m,4.9,.04,4.2),23,.085)for m in(38,50,57,62,66,69,74)];[put(piano(m,4.8),23+.05*i,.12,0,1)for i,m in enumerate((50,57,62,66,74,81))]
n=int(3*R);t=np.arange(n)/R;M=1<<21;F=np.fft.rfft(rng.standard_normal((n,2))*np.exp(-t*2)[:,None]*np.minimum(t/.03,1)[:,None],M,axis=0);f=np.fft.rfftfreq(M,1/R);F*=(1/(1+(f/2600)**4)*(f>150))[:,None];ir=np.fft.irfft(F,M,axis=0);ir/=np.sqrt((ir**2).sum(0))
x=dry+.75*np.fft.irfft(np.fft.rfft(wet,M,axis=0)*np.fft.rfft(ir,M,axis=0),M,axis=0)[:N];x*=np.clip((L-T)/2,0,1)[:,None];x*=.5/np.abs(x).max()
def save(n,x):
    w=wave.open(n,'wb');w.setnchannels(2);w.setsampwidth(2);w.setframerate(R);w.writeframes((x*32767).astype('<i2').tobytes());w.close()
save('score.wav',x);F=np.abs(np.fft.rfft(x.mean(1)))**2;f=np.fft.rfftfreq(N,1/R);print('loud %.1f dB, hiss above 5 kHz %.5f, low %.2f'%(20*np.log10(np.sqrt((x**2).mean())),F[f>5000].sum()/F.sum(),F[f<150].sum()/F.sum()))
for n,a in(('tick',piano(86,.8,.5)*.18),('go',deep(2,44)*.35)):save(n+'.wav',np.stack([a,a],1))
