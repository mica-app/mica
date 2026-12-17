precision highp float;
uniform sampler2D wall;uniform vec2 R;uniform float t,w,A,B,G,yaw,pit,Z,warp;
float H(vec2 p){p=fract(p*vec2(123.34,456.21));p+=dot(p,p+45.32);return fract(p.x*p.y);}
float N(vec2 p){vec2 i=floor(p),f=fract(p);f=f*f*(3.-2.*f);return mix(mix(H(i),H(i+vec2(1,0)),f.x),mix(H(i+vec2(0,1)),H(i+vec2(1,1)),f.x),f.y);}
mat2 M=mat2(1.6,1.2,-1.2,1.6);
float F(vec2 p){float a=.5,s=0.;for(int i=0;i<5;i++){s+=a*N(p);p=M*p;a*=.5;}return s;}
float Q(vec2 p){float a=.5,s=0.;for(int i=0;i<5;i++){float n=1.-abs(2.*N(p)-1.);s+=a*n*n;p=M*p;a*=.5;}return s;}
float stars(vec2 p,float k){vec2 g=p*k,i=floor(g),f=fract(g)-.5;float h=H(i);vec2 o=vec2(H(i+7.),H(i+13.))-.5;float d=length(f-o*.7);return step(.86,h)*smoothstep(.09,0.,d)*(.55+.45*sin(t*(1.+h*3.)+h*40.));}
const float hz=-.2;
float W(vec2 u){u=abs(mod(u,2.)-1.);return dot(texture2D(wall,u).rgb,vec3(.33));}
vec3 rock(vec2 p){float y=p.y-hz;vec3 c=vec3(0);
 for(int i=0;i<3;i++){float k=float(i),o=2.-k;float cave=.30+.34*k-abs(p.x+.12*k)*(.0)+.0;vec2 m=vec2(p.x/(1.05+.36*k),(y-.02)/(.80+.30*k));float n=.20*(F(p*2.3+k*9.)-.5)+.10*(F(p*6.+k*4.)-.5);float hole=length(m)+n-.78;if(i==0||hole>0.){vec2 u=p*(.62-.11*k)*(1.+.0*cave)+vec2(yaw*.25*k,0.)+k*.37;float a=W(u),e=.006,lx=W(u+vec2(e*sign(p.x-.2),0.)),ly=W(u+vec2(0.,e));float rel=clamp(.5+(a-lx)*2.6+(a-ly)*1.8,0.,1.6);float lit=exp(-dot(p-vec2(.2,.25),p-vec2(.2,.25))*(.55+.28*k));vec3 l=vec3(.88,.94,1.)*pow(a,1.05)*(1.0+rel)*(.22+lit*(1.1-.3*k));if(i>0){l+=vec3(.55,.70,.82)*exp(-hole*9.)*.30*lit;c*=0.;}c=l;}if(i==0){float s=exp(-dot(p-vec2(.15,.45),p-vec2(.15,.45))*1.7);c=c*.55+vec3(.30,.40,.48)*s*.55;}}
 float sh=p.x-.18+(p.y-1.)*-.40;c+=vec3(.36,.46,.54)*exp(-sh*sh*9.)*smoothstep(-.5,1.1,p.y)*(.45+.55*F(vec2(p.x*4.+t*.05,p.y*2.-t*.04)))*.75;return c;}
vec3 dunes(vec2 p){float y=p.y-hz;vec2 sun=vec2(.62,.30);vec3 c=mix(vec3(.93,.70,.30),vec3(.17,.12,.055),smoothstep(0.,1.15,y));float d=length(vec2(p.x-sun.x,y-sun.y));c+=vec3(1.,.82,.45)*(.030/(d*d+.022))*.5;c=mix(c,vec3(1.,.93,.72),smoothstep(.098,.09,d));
 for(int i=0;i<5;i++){float k=float(i),s=1.+k*.12,x=p.x*(1.5-k*.2)+k*3.7+yaw*.35*k*.2;float n=N(vec2(x,k)),cr=1.-abs(2.*fract(x*.42+n*.22)-1.);float hh=.30-.17*k+.20*cr*cr+.07*n;float yy=y-hh;if(yy<0.){float ph=fract(x*.42+n*.22);float side=smoothstep(.40,.60,ph-yy*.35)*(1.-smoothstep(.72,.97,ph));float rip=sin((yy*120.+x*30.+N(vec2(x*5.,yy*8.))*9.)/(1.+k*.35))*.5+.5;vec3 l=mix(vec3(.86,.61,.24),vec3(.17,.105,.04),side);l*=mix(1.,.80+.28*rip,smoothstep(0.,3.,k));l=mix(l,vec3(.78,.57,.25),.55-.15*k>0.?.55-.15*k:0.);c=l*(1.-.10*k)+vec3(.9,.7,.35)*smoothstep(-.012,0.,yy)*(1.-side)*.35;}}
 float wind=N(vec2(p.x*3.-t*2.6,p.y*22.));c+=vec3(.9,.7,.4)*pow(wind,4.)*smoothstep(.5,-.1,abs(y-.05))*.22;return c*.80;}
vec3 ice(vec2 p){float y=p.y-hz;vec3 c=mix(vec3(.008,.055,.115),vec3(.03,.36,.52),smoothstep(-.1,1.35,y));vec2 o=p-vec2(.35,1.75);float a=atan(o.x,-o.y),r=N(vec2(a*11.+t*.16,1.))*N(vec2(a*23.-t*.22,5.));c+=vec3(.30,.80,.95)*pow(r,1.3)*1.5*smoothstep(-.3,1.3,y)*exp(-abs(a)*1.1);
 for(int i=0;i<3;i++){float k=float(i),x=p.x*(1.1+k*.35)+k*5.3;float hh=.10+.62*pow(abs(p.x)/1.7,1.6)*(1.15-k*.28)+.20*Q(vec2(x*1.1,k*3.))-.12*k;if(y<hh){float f=Q(vec2(x*2.2,y*2.6+k*4.)),e=smoothstep(.05,0.,hh-y);vec3 l=mix(vec3(.02,.15,.25),vec3(.16,.52,.66),f*f*1.3)*(1.-.28*k)+vec3(.4,.85,.95)*e*.22;c=mix(l,c,.50-.16*k);}}
 return c;}
vec3 moon(vec2 p){float y=p.y-hz;vec3 c=mix(vec3(.012,.07,.075),vec3(.003,.012,.022),smoothstep(0.,.9,y));c+=vec3(.8,.95,1.)*(stars(p,26.)+stars(p+3.,44.)*.6)*smoothstep(.1,.5,y);
 for(int i=0;i<4;i++){float k=float(i),x=p.x+k*.7;float yc=.20+.13*k+.20*sin(x*1.5+k*1.9+t*.13)+.12*N(vec2(x*2.3+t*.1,k)),d=y-yc;float a=smoothstep(-.035,.03,d)*exp(-max(d,0.)*(2.5-k*.25));float s=.30+.70*N(vec2(x*20.+sin(t*.3+x*2.)*.8,t*.35+k*9.));s*=.45+.75*N(vec2(x*2.6-t*.16,k*3.));c+=a*s*mix(vec3(.16,.98,.50),vec3(.03,.42,.62),smoothstep(0.,.75,d))*(.95-k*.12);}
 for(int i=0;i<2;i++){float k=float(i),sc=10.-k*4.2,x=p.x*sc+k*3.3,ci=floor(x),fx=fract(x)-.5,h=.12+.26*H(vec2(ci,k+2.))*(.35+.65*smoothstep(.2,1.5,abs(p.x)))*(1.+k*.75);float b=.03+.05*N(vec2(p.x*2.,k));float yy=(y-b)/h;float wd=(1.-yy)*.50*(.62+.38*(1.-fract(yy*7.)));if(y<b||(yy<1.&&abs(fx)<wd))c=mix(vec3(.004,.022,.024),vec3(.01,.055,.055),(1.-k)*.8);}
 return c;}
float peak(float x,float s){float a=.5,h=0.,f=1.1;x+=s*3.1;for(int i=0;i<5;i++){float n=1.-abs(2.*N(vec2(x*f,s*7.+float(i)*3.))-1.);h+=a*n;f*=2.1;a*=.46;}return h;}
vec3 chalk(vec2 p){float y=p.y-hz;vec3 c=mix(vec3(.60,.70,.77),vec3(.13,.21,.30),smoothstep(-.1,1.15,y));float cl=F(vec2(p.x*1.1+t*.03,y*2.6+4.));c=mix(c,vec3(.80,.86,.90),smoothstep(.45,.85,cl)*.55);
 for(int i=0;i<3;i++){float k=float(i),x=p.x*(.8+.15*k)+yaw*.10*k;float pk=peak(x,k+1.);float hh=(.98-.26*k)*pk-.06-.10*k+.18*smoothstep(.1,1.7,abs(p.x));if(y<hh){float d=hh-y;vec2 u=vec2(x*2.2,y*2.2)+k*5.;float e=.02;u+=.35*vec2(F(u*1.5),F(u*1.5+9.));float f=Q(u),fx=Q(u+vec2(e,0)),fy=Q(u+vec2(0,e));float lit=clamp(.52+(f-fx)/e*.20+(f-fy)/e*.10,0.,1.);float rk=smoothstep(.50,.72,f+.12*N(u*6.))*smoothstep(.0,.10,d);vec3 l=mix(vec3(.12,.23,.35),vec3(1.05,1.08,1.1),smoothstep(.22,.82,lit));l=mix(l,vec3(.07,.10,.135)*(.7+lit),rk*.8);c=mix(l,vec3(.58,.68,.75),clamp(.52-.24*k+.55*smoothstep(.34,0.,y),0.,.9));}}
 return c*.86;}
vec3 space(vec2 p){float a=t*.012;p=mat2(cos(a),sin(a),-sin(a),cos(a))*p;vec2 q=p*.95+vec2(2.,.4);vec2 r=vec2(F(q+t*.015),F(q+5.2));float f=F(q+1.9*r),g=Q(q*1.2+r*1.4);vec3 c=mix(vec3(.004,.010,.022),vec3(.02,.30,.40),smoothstep(.32,.80,f));c+=vec3(.95,.66,.22)*pow(smoothstep(.36,.86,g*f*1.9),1.6)*.85;c+=vec3(.10,.28,.62)*smoothstep(.45,.9,r.x)*.45;c*=.35+1.05*smoothstep(.25,.75,r.y+.12);c+=vec3(.9,.96,1.)*(stars(p,20.)*1.4+stars(p+9.,38.)*.9+stars(p+4.,64.)*.5);return c;}
vec3 streak(vec2 p){p-=vec2(0,.04);float l=length(p),a=atan(p.y,p.x)/6.2832;vec3 c=vec3(0);for(int i=0;i<3;i++){float k=float(i),n=90.+60.*k,id=floor(a*n),h=H(vec2(id,k+3.)),f=abs(fract(a*n)-.5);float z=fract(h*9.+warp*(.5+h*.5)-.32/l*(.5+h));float s=smoothstep(.5,.05,f)*smoothstep(.75,1.,z)*step(.62,h);vec3 tn=h<.72?vec3(.2,.8,.6):h<.82?vec3(.95,.75,.35):h<.92?vec3(.3,.7,.95):vec3(.9);c+=s*tn*smoothstep(.08,.9,l);}return c*.65;}
vec3 sky(float k,vec2 p){return k<.5?rock(p):k<1.5?dunes(p):k<2.5?ice(p):k<3.5?moon(p):k<4.5?chalk(p):space(p);}
vec3 place(float k,vec2 p){if(k>5.5)return streak(p);if(k>.5&&k<1.5||p.y>hz)return sky(k,p);
 float d=hz-p.y;vec2 q=p;q.x+=(N(vec2(p.x*7.,d*46.-t*.55))-.5)*.10*smoothstep(0.,.25,d);q.y=hz+d*(1.02+.1*N(vec2(p.x*4.,d*30.+t*.4)));vec3 c=sky(k,q);float fr=mix(.62,.20,smoothstep(0.,.8,d));
 if(k<.5){float f=Q(vec2(p.x/(d+.35),1./(d+.35))*1.6);c=c*.5+vec3(.07,.076,.084)*f*smoothstep(0.,.5,d);fr=.9;}
 if(k>1.5&&k<2.5){vec2 u=vec2(p.x/(d+.3),1./(d+.3))*2.2;float z=abs(N(u+t*.35)-N(u*1.3-t*.28));c+=vec3(.25,.75,.9)*pow(1.-z,9.)*.28*smoothstep(0.,.4,d);}
 if(k>3.5&&k<4.5)c=mix(c,vec3(.62,.72,.79),.32);
 c*=fr;c+=vec3(.55,.7,.8)*smoothstep(.02,0.,d)*.05;return c;}
void main(){vec2 p=(gl_FragCoord.xy*2.-R)/R.y;vec2 s=p;p*=Z;p.x+=yaw*.55;p.y-=pit*.3;
 float e=gl_FragCoord.x/R.x*.82+(gl_FragCoord.y/R.y)*.18,m=smoothstep(0.,.10,w*1.14-.02-e);
 vec3 c=m<=0.?place(A,p):m>=1.?place(B,p):mix(place(A,p),place(B,p),m);
 if(m>0.&&m<1.)c+=vec3(1.,.98,.92)*m*(1.-m)*1.1;
 float v=smoothstep(2.5,.45,length(s*vec2(.72,1.)));c*=mix(.45,1.,v);c*=1.-.6*smoothstep(-.6,-1.,s.y);c*=1.-.35*smoothstep(.65,1.,s.y);
 c=c*G*1.45;c=c/(1.+.35*c);c+=(H(gl_FragCoord.xy+fract(t))-.5)*.014;gl_FragColor=vec4(c,1.);}
