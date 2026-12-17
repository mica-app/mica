import numpy as np, cs
K={'sp':(0.4073789789883127,0.09130619261810786,-1.1205513433859977),'hp':(0.4014453051126627,0.045761498091308354,-1.0239461954323943)}
def ref(x,mode):
    k,hg,G=K[mode]; p=cs.process(x,mode); y=cs.assemble(p,k,hg)*10**(G/20); o,_=cs.limiter(y); return o

def ref_scaled(x,mode,room_scale,harm_scale):
    k,hg,G=K[mode]; p=cs.process(x,mode); y=cs.assemble(p,k*room_scale,hg*harm_scale)*10**(G/20); o,_=cs.limiter(y); return o
