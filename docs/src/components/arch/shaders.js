// The programs that run on the graphics card. `W` is the start of Blood's list, four numbers at a time.
const HEAD = `#version 300 es
precision highp float;precision highp int;
uniform vec4 W[32];
#define VIEW mat4(W[0],W[1],W[2],W[3])
#define SHADOW mat4(W[4],W[5],W[6],W[7])
#define CAM W[8].xyz
#define TIME W[12].x
#define REVEAL W[12].y
#define DAY W[12].z
#define STORM W[12].w
const vec3 TEAL=vec3(.035,.62,.49);
`;
const VS = HEAD + `layout(location=0) in vec3 aPos;layout(location=1) in vec3 aNor;layout(location=2) in vec3 aCol;layout(location=3) in vec3 aExt;
`;
const NOISE = `
float h3(ivec3 p){uint n=uint(p.x)*73856093u^uint(p.y)*19349663u^uint(p.z)*83492791u;n=(n^(n>>15))*0x2c1b3c6du;n=(n^(n>>12))*0x297a2d39u;return float((n^(n>>15))>>8)/16777216.;}
float n3(vec3 x){vec3 i=floor(x),f=x-i;f=f*f*f*(f*(f*6.-15.)+10.);ivec3 p=ivec3(i);const ivec2 o=ivec2(0,1);
return mix(mix(mix(h3(p),h3(p+o.yxx),f.x),mix(h3(p+o.xyx),h3(p+o.yyx),f.x),f.y),mix(mix(h3(p+o.xxy),h3(p+o.yxy),f.x),mix(h3(p+o.xyy),h3(p+o.yyy),f.x),f.y),f.z);}
`;
const SHADE = `
uniform highp sampler2DShadow uShadow;
float unshadowed(vec3 P,vec3 N){vec3 s=(SHADOW*vec4(P+N*.05,1.)).xyz*.5+.5;
  if(any(lessThan(s,vec3(.005)))||any(greaterThan(s,vec3(.995))))return 1.;
  float r=0.,px=1.5/float(textureSize(uShadow,0).x);
  for(int y=-1;y<=1;y++)for(int x=-1;x<=1;x++)r+=texture(uShadow,vec3(s.xy+vec2(x,y)*px,s.z-.0011));
  float e=max(abs(s.x-.5),abs(s.y-.5));return mix(r/9.,1.,smoothstep(.4,.5,e));}
`;
// Two far lights and a soft one from the front, sky light, the keystone's glow, shadows and haze.
const LIGHT = `
${SHADE}
out vec4 oCol;
vec3 ray(vec3 alb,vec3 N,vec3 V,vec3 L,vec3 c,float rough){float nl=max(dot(N,L),0.);if(nl<=0.)return vec3(0.);
  vec3 H=normalize(L+V);float nh=max(dot(N,H),0.),nv=max(dot(N,V),.05),a=rough*rough,a2=a*a,d=nh*nh*(a2-1.)+1.;
  float f=1.-max(dot(H,V),0.);f=.04+.96*f*f*f*f*f;
  float spec=a2/(3.1416*d*d)*f/(4.*mix(nl*nv,1.,a)+.05);
  return (alb/3.1416+spec)*c*nl;}
vec3 lit(vec3 alb,vec3 N,vec3 P,float rough,float ao){vec3 V=normalize(CAM-P);float sh=unshadowed(P,N);
  vec3 c=ray(alb,N,V,W[16].xyz,W[17].rgb,rough)*mix(1.,sh,W[16].w)+ray(alb,N,V,W[18].xyz,W[19].rgb,rough)*mix(1.,sh,W[18].w)
    +ray(alb,N,V,W[20].xyz,W[21].rgb,rough)*ao;
  c+=alb/3.1416*mix(W[23].rgb,W[22].rgb,N.y*.5+.5)*ao;
  vec3 g=W[24].xyz-P;float d=length(g);float cut=max(1.-pow(d/22.,4.),0.);
  c+=ray(alb,N,V,g/max(d,.01),vec3(.07,.60,.49)*W[24].w*.6*cut*cut/pow(max(d,.3),1.6),rough);return c;}
vec3 haze(vec3 c,vec3 P){return mix(c,W[14].rgb,smoothstep(30.,150.,distance(P,CAM)));}
void done(vec3 c){if(!(c.r+c.g+c.b<1e5))c=vec3(0.);oCol=vec4(clamp(c,0.,20.),1.);}
`;
// Before REVEAL reaches a point it is a dark grid, like a game that has not drawn yet.
const PAINT = `
void painted(vec3 alb,vec3 N,vec3 P,float grid,vec3 own,float ao){
  float d=length(P.xz)+sin(atan(P.z,P.x+1e-5)*7.+P.y)*.5;
  float on=1.-smoothstep(REVEAL-1.5,REVEAL,d);
  float rim=smoothstep(REVEAL-3.,REVEAL,d)*(1.-smoothstep(REVEAL,REVEAL+.6,d))*step(.01,REVEAL);
  vec3 c=lit(mix(vec3(.012,.022,.042),alb,on),N,P,1.,ao);
  vec2 q=P.xz*.5,w=fwidth(q)*1.2,a=abs(fract(q-.5)-.5)/max(w,vec2(1e-4));
  float g=(1.-min(min(a.x,a.y),1.))*grid,off=(d-mod(TIME*6.,60.))*.4;
  c+=vec3(.05,.42,.38)*(1.-on)*g*exp(-d*.035)*(.55+exp(-off*off)*1.6)+vec3(.2,1.5,1.25)*rim+own*on;
  done(haze(c,P));}
`;
const PLACE_STONE = 'uniform mat4 M[20];';

export const shaders = {
  world: [VS + `out vec3 vP,vN,vC,vE;void main(){vP=aPos;vN=aNor;vC=aCol;vE=aExt;gl_Position=VIEW*vec4(aPos,1.);}`,
    HEAD + LIGHT + PAINT + `in vec3 vP,vN,vC,vE;uniform sampler2D uStone;void main(){vec3 N=normalize(vN),c=vC;
    if(vE.x>.9){vec4 a=texture(uStone,mat2(.8,.6,-.6,.8)*vP.xz*.55),b=texture(uStone,vP.zx*.061);float dust=smoothstep(.32,.5,vC.r-vC.g*.55);
      float path=exp(-pow(abs(vP.x-sin(vP.z*.09)*3.*smoothstep(4.,30.,-vP.z))/1.05,4.));
      c=mix(c*(.6+b.a*.8),vec3(.58,.41,.21)*(.62+a.b*.3+b.a*.45),path*(.75+.25*a.a));N=normalize(N+vec3(a.r-.5,0.,a.g-.5)*path*.9);}
    painted(c,N,vP,vE.x,vec3(1.,.66,.26)*vE.y*W[13].w,1.);}`],
  tree: [VS + `layout(location=4) in vec4 iPlace;layout(location=5) in vec2 iSize;layout(location=6) in vec3 iCol;out vec3 vP,vN,vC,vE;
    void main(){float s=sin(iPlace.w),c=cos(iPlace.w);mat3 r=mat3(c,0.,-s,0.,1.,0.,s,0.,c);vec3 p=aPos*iSize.xyx;
    p.xz+=sin(TIME*.9+iPlace.x+aPos.yy*vec2(1.3,1.7))*.018*aPos.y;vP=r*p+iPlace.xyz;vN=r*aNor;vE=aExt;vC=aExt.x>.05?aCol*iCol:aCol;gl_Position=VIEW*vec4(vP,1.);}`,
    HEAD + LIGHT + PAINT + `in vec3 vP,vN,vC,vE;void main(){vec3 N=normalize(vN);
    // Low sun shines through the leaves.
    float thin=pow(max(dot(normalize(vP-CAM),W[18].xyz),0.),6.)*vE.x*10.;
    painted(vC,N,vP,vE.x,vC*W[19].rgb*thin*.12,1.);}`],
  treeShadow: [VS + `layout(location=4) in vec4 iPlace;layout(location=5) in vec2 iSize;void main(){float s=sin(iPlace.w),c=cos(iPlace.w);vec3 p=aPos*iSize.xyx;p=mat3(c,0.,-s,0.,1.,0.,s,0.,c)*p+iPlace.xyz;gl_Position=SHADOW*vec4(p,1.);}`,
    HEAD + 'void main(){}'],
  stoneShadow: [VS + PLACE_STONE + 'uniform int uBad;void main(){gl_Position=SHADOW*M[uBad>0?18:int(aExt.x+.5)]*vec4(aPos,1.);}', HEAD + 'void main(){}'],
  worldShadow: [VS + 'void main(){gl_Position=SHADOW*vec4(aPos,1.);}', HEAD + 'void main(){}'],
  stone: [VS + PLACE_STONE + `uniform vec4 S[20];uniform int uBad;out vec3 vP,vN,vQ,vO;out float vChip;flat out vec4 vS;flat out int vId;flat out mat3 vM;
    void main(){int id=uBad>0?18:int(aExt.x+.5);mat4 m=M[id];vS=S[id];vId=id;vM=mat3(m);vQ=aCol;vO=aNor;vChip=aExt.y;vP=(m*vec4(aPos,1.)).xyz;vN=vM*aNor;gl_Position=VIEW*vec4(vP,1.);}`,
    HEAD + LIGHT + NOISE + `in vec3 vP,vN,vQ,vO;in float vChip;flat in vec4 vS;flat in int vId;flat in mat3 vM;uniform sampler2D uStone,uSigns;
    uniform vec4 uHalf;
    float sign2(vec2 p,int k){p/=.72;if(abs(p.x)>.49||abs(p.y)>.49)return -1.;return texture(uSigns,vec2((p.x+.5+float(k))/4.,p.y+.5)).r*2.-1.;}
    // Height of the hand work on a face: the smooth strip around it, tool marks, and the cut symbol.
    float work(vec2 p,vec2 h,float front,int k,vec2 seed){vec2 r=h-abs(p);float d=min(r.x,r.y);
      float strip=1.-smoothstep(.07,.105,d);
      float t=r.x<r.y?p.y:p.x;float groove=.5+.5*sin(t*150.+sin(t*23.+seed.x*9.)*2.+sin(d*70.+t*9.)*.8+seed.y*6.);
      float y=-strip*.011-groove*strip*.0011;
      return y-front*smoothstep(-.02,.13,sign2(p,k))*.042;}
    void main(){int id=vId>17?2:vId;float bad=vId>17?1.:0.;vec3 h=id<8?vec3(uHalf.xy,.675):vec3(uHalf.zw,.675);
      vec3 q=vQ,s=vec3(vO.x<0.?-1.:1.,vO.y<0.?-1.:1.,vO.z<0.?-1.:1.),k=abs(vO);
      // The side of the block this point is on, and its two directions along that side.
      vec2 p,e;vec3 U,V;float front=0.;
      if(k.z>max(k.x,k.y)){p=vec2(q.x*s.z,q.y);e=h.xy;U=vec3(s.z,0.,0.);V=vec3(0.,1.,0.);front=1.;}
      else if(k.x>k.y){p=vec2(q.z*s.x,q.y);e=h.zy;U=vec3(0.,0.,s.x);V=vec3(0.,1.,0.);}
      else{p=vec2(q.x,q.z);e=h.xz;U=vec3(1.,0.,0.);V=vec3(0.,0.,1.);}
      float n=float(vId);vec2 seed=fract(vec2(n*.618,n*.381)+(front>.5?0.:.37));int kind=id<8?0:id<13?1:2;
      vec2 uv=p*.42+seed*7.;vec4 a=texture(uStone,uv),b=texture(uStone,p*1.31+seed*3.),w=texture(uStone,p*.13+seed);
      float rim=min(e.x-abs(p.x),e.y-abs(p.y)),strip=1.-smoothstep(.07,.105,rim);
      const float E=.0035;float y0=work(p,e,front,kind,seed);
      vec2 g=vec2(work(p+vec2(E,0.),e,front,kind,seed)-y0,work(p+vec2(0.,E),e,front,kind,seed)-y0)/E;
      float rough=mix(1.,.3,strip)+vChip*.6;
      g+=((a.rg-.5)*1.25+(b.rg-.5)*.7)*rough;
      g=clamp(g,-1.6,1.6);
      vec3 N=normalize(vN-vM*(U*g.x+V*g.y));
      // Colour: warm Cotswold limestone, each block its own shade, with layers and weather on it.
      float r1=fract(n*.7548+.1),r2=fract(n*.5698+.3);
      vec3 c=mix(vec3(.66,.485,.27),vec3(.80,.67,.46),r1);c=mix(c,vec3(.60,.55,.46),r2*r2*.5);
      c*=.78+.34*a.b+.2*(b.b-.5);
      float bands=texture(uStone,vec2(p.x*.05,p.y*.33)+seed.yx).a;c*=mix(vec3(1.06,1.,.9),vec3(.88,.86,.86),smoothstep(.35,.7,bands));
      c=mix(c,vec3(.45,.27,.11),smoothstep(.56,.8,w.a+(.5-a.b)*.3)*.35);
      // Fresh stone where a chip came off, dirt in the dents, pale lichen, moss on top.
      c=mix(c,vec3(.80,.69,.50),smoothstep(.15,.7,vChip)*.55);
      c=mix(c,c*vec3(.42,.37,.31),(1.-smoothstep(.15,.5,a.b))*.55);
      float spots=smoothstep(.6,.72,texture(uStone,p*.31+seed.yx*5.).a+b.a*.12-.05);
      c=mix(c,r2>.5?vec3(.52,.53,.40):vec3(.62,.40,.12),spots*(.3+.3*b.b));
      float moss=smoothstep(.45,.95,N.y*.55+w.a*.75+(.5-a.b)*.4)*step(.2,vN.y);c=mix(c,vec3(.085,.115,.03)*(.6+b.b),moss*.8);
      c=mix(c,vec3(.11,.095,.10)*(.6+a.b),bad);
      float sg=front>.5?sign2(p,kind):-1.,cut=smoothstep(-.02,.13,sg);
      c*=1.-cut*.55;
      float ao=mix(1.,.55+.45*a.b,.6)*(1.-cut*.35)*(1.-vS.w*(1.-smoothstep(.0,.05,rim))*.6);
      vec3 o=lit(c,N,vP,.86-.12*strip,ao);
      o+=TEAL*(cut*vS.x*1.9+smoothstep(-.35,.1,sg)*(1.-cut)*vS.x*.10*step(-.9,sg)+vS.y*(.3+a.b*a.b*1.4));
      float cr=1.-abs(n3(q*2.1+7.)*2.-1.);cr=smoothstep(.93,.99,cr+(a.b-.5)*.05);
      o=mix(o,o*.3,cr*min(vS.z,1.))+vec3(1.7,.2,.05)*cr*vS.z;
      done(haze(o,vP));}`],
  key: [VS + PLACE_STONE + `uniform vec4 S[20];out vec3 vP,vN,vQ,vO;flat out vec4 vS;flat out mat3 vM;void main(){mat4 m=M[19];vS=S[19];vM=mat3(m);vQ=aPos;vO=aNor;vP=(m*vec4(aPos,1.)).xyz;vN=vM*aNor;gl_Position=VIEW*vec4(vP,1.);}`,
    HEAD + LIGHT + NOISE + `in vec3 vP,vN,vQ,vO;flat in vec4 vS;flat in mat3 vM;uniform sampler2D uSigns;
    void main(){vec3 N=normalize(vN),V=normalize(CAM-vP);float fr=1.-max(dot(N,V),0.);fr*=fr;
      // Look into the crystal: veins at three depths, seen through its surface.
      vec3 into=transpose(vM)*refract(-V,N,.7);float veins=0.,mist=0.;
      for(int i=0;i<3;i++){vec3 q=vQ+into*(.08+float(i)*.22);float t=TIME*.12;
        float a=1.-abs(n3(q*vec3(2.6,1.7,2.6)+vec3(0.,t,float(i)*3.))*2.-1.),b=1.-abs(n3(q*5.3-vec3(t,0.,float(i)*5.))*2.-1.);
        veins+=(pow(max(a,0.),12.)+pow(max(b,0.),16.)*.5)*(1.-float(i)*.25);mist+=n3(q*1.6+vec3(t,0.,0.))*.33;}
      vec2 p=vec2(vQ.x*sign(vO.z),vQ.y)/.78;float s=abs(vO.z)>.9&&abs(p.x)<.49&&abs(p.y)<.49?texture(uSigns,vec2((p.x+3.5)/4.,p.y+.5)).r*2.-1.:-1.;
      float cut=smoothstep(-.02,.12,s);
      vec3 c=min(lit(vec3(.02,.17,.145),N,vP,.16,1.),vec3(1.2));
      vec3 R=reflect(-V,N);c+=mix(W[23].rgb,W[22].rgb*1.4,smoothstep(-.2,.6,R.y))*fr*.7;
      c+=TEAL*vS.x*(.1+mist*mist*.55+fr*.75+veins*.62)+vec3(.4,1.35,1.15)*vS.x*(cut*.95+smoothstep(-.6,0.,s)*.12);
      done(haze(c,vP));}`],
  grass: [VS + SHADE + `layout(location=4) in vec4 iPlace;layout(location=5) in vec4 iSize;out float vH,vR,vD,vL;
    void main(){float d=length(iPlace.xz),g=1.-smoothstep(REVEAL-4.,REVEAL,d);float s=sin(iPlace.w),c=cos(iPlace.w);
    vec3 p=vec3(aPos.x*iSize.x,aPos.y*iSize.y,aPos.z)*vec3(step(.01,g),g,g)*step(.01,iSize.y);
    p.xz+=iSize.zw*p.y;p.xz=mat2(c,s,-s,c)*p.xz;
    float wind=sin(TIME*1.6+iPlace.x*.5+iPlace.z*.35)*.5+sin(TIME*3.1+iPlace.x*1.7)*.2;p.x+=wind*.16*aPos.y*g*step(.01,iSize.y);
    p+=iPlace.xyz;vL=mix(.45,1.,unshadowed(p,vec3(0.,1.,0.)));vH=aPos.y;vR=fract(sin(iPlace.x*71.3+iPlace.z*33.1)*437.5);vD=smoothstep(REVEAL-5.,REVEAL,d);gl_Position=VIEW*vec4(p,1.);}`,
    HEAD + `in float vH,vR,vD,vL;out vec4 oCol;void main(){
      vec3 c=mix(vec3(.03,.085,.02),mix(vec3(.2,.34,.06),vec3(.62,.52,.14),vR*vR*vR),vH*vH*.8+vH*.2)*W[13].y*vL;
      oCol=vec4(c+vec3(.1,.9,.75)*vD*vH,1.);}`],
  flower: [HEAD + `layout(location=0) in vec3 aPos;layout(location=1) in vec3 aCol;uniform float uPx;out vec3 vC;void main(){vC=aCol;vec3 q=aPos;q.x+=sin(TIME*1.6+q.x*.5+q.z*.35)*.04;
    gl_Position=VIEW*vec4(q,1.);gl_PointSize=uPx*.17*(1.-smoothstep(REVEAL-6.,REVEAL-2.,length(aPos.xz)))/max(gl_Position.w,.1);}`,
    HEAD + `in vec3 vC;out vec4 oCol;void main(){vec2 p=gl_PointCoord-.5;float a=atan(p.y,p.x+1e-5),d=length(p);if(d>.3+.17*abs(cos(a*2.5)))discard;
    oCol=vec4(mix(vC*(.7+d),vec3(1.,.72,.12),1.-smoothstep(.1,.15,d))*W[13].y*.85,1.);}`],
  bird: [HEAD + `const vec3 B[6]=vec3[6](vec3(0.,0.,.12),vec3(0.,0.,-.16),vec3(1.,0.,-.12),vec3(0.,0.,.12),vec3(-1.,0.,-.12),vec3(0.,0.,-.16));
    void main(){float id=float(gl_InstanceID);vec3 p=B[gl_VertexID];p.y+=abs(p.x)*sin(TIME*(7.+mod(id,3.))+id*2.)*.55;p.x*=.9;float a=TIME*.07+id*.09+floor(id/6.)*1.7;
    vec3 c=vec3(sin(a)*24.,9.+mod(id*2.7,4.)+sin(TIME*.4+id)*.6,-26.+cos(a)*13.);p.xz=mat2(cos(a),sin(a),-sin(a),cos(a))*p.zx;gl_Position=VIEW*vec4(c+p*.5,1.);}`,
    HEAD + 'out vec4 oCol;void main(){oCol=vec4(vec3(.05,.055,.08)*W[13].z,W[13].z);}'],
  ghost: [VS + `uniform mat4 H[18];uniform float G[18];out float vG;void main(){int id=int(aExt.x+.5);vG=G[id];gl_Position=VIEW*H[id]*vec4(aPos,1.);if(vG<.01)gl_Position=vec4(9.,9.,9.,1.);}`,
    HEAD + 'in float vG;out vec4 oCol;void main(){oCol=vec4(TEAL*vG*1.3,0.);}'],
  spark: [HEAD + `layout(location=0) in vec4 aPos;layout(location=1) in float own;uniform float uPx;out vec3 vC;
    void main(){gl_Position=VIEW*vec4(aPos.xyz,1.);float light=aPos.w,z=gl_Position.w,big=own>.985?3.2:1.;
      gl_PointSize=max(uPx*W[28].x*big*(.35+light*.65)*(.6+own*.7)/max(z,.1),1.)*step(fract(own*57.),W[28].w);
      vec3 teal=mix(vec3(.05,.75,.62),vec3(.22,1.,.84),own*own),gold=mix(vec3(1.,.36,.05),vec3(1.,.66,.2),own*own);
      vC=mix(teal,gold,step(fract(own*13.),W[28].y))*light*W[28].z*(big>2.?.55:1.)*smoothstep(.6,2.5,z);}`,
    HEAD + `in vec3 vC;out vec4 oCol;void main(){float d=length(gl_PointCoord-.5)*2.,a=max(1.-d,0.);oCol=vec4(vC*(a*a*.9+1.-smoothstep(0.,.35,d)),0.);}`],
};

const FULL = HEAD + 'out vec2 vUv;void main(){vec2 p=vec2(gl_VertexID==1?3.:-1.,gl_VertexID==2?3.:-1.);vUv=p*.5+.5;gl_Position=vec4(p,1.,1.);}';
shaders.sky = [FULL, HEAD + `in vec2 vUv;out vec4 oCol;
  float h(vec3 p){uvec3 q=uvec3(ivec3(floor(p+.5)));uint n=q.x*73856093u^q.y*19349663u^q.z*83492791u;n=(n^(n>>15))*0x2c1b3c6du;n=(n^(n>>12))*0x297a2d39u;return float((n^(n>>15))>>8)/16777216.;}
  float n(vec2 p){vec2 i=floor(p),f=p-i;f=f*f*(3.-2.*f);return mix(mix(h(vec3(i,0.)),h(vec3(i+vec2(1,0),0.)),f.x),mix(h(vec3(i+vec2(0,1),0.)),h(vec3(i+vec2(1,1),0.)),f.x),f.y);}
  void main(){vec2 c=vUv*2.-1.;vec3 p=normalize(W[11].xyz+W[9].xyz*c.x+W[10].xyz*c.y);float y=max(p.y,0.);const vec3 SUN=vec3(.1278,.1278,-.9835);
  vec3 night=mix(vec3(.012,.03,.06),vec3(.003,.007,.018),sqrt(y));
  for(float k=0.;k<2.;k++){vec3 q=p*(70.+k*60.),id=floor(q);float hs=h(id+k*700.);vec3 of=vec3(h(id+11.),h(id+22.),h(id+33.))*.5-.25;
    float sd=length(fract(q)-.5-of),big=.05+.09*h(id+44.);night+=step(.965,hs)*(1.-smoothstep(big*.15,big,sd))*(.55+.45*sin(TIME*(1.+hs*2.)+hs*900.))*smoothstep(0.,.25,p.y)*mix(vec3(.6,.95,1.),vec3(1.,.9,.7),h(id+55.))*(1.1-k*.4);}
  night+=vec3(.02,.075,.085)*n(p.xy*3.+p.z*2.)*n(p.yz*6.)*(1.-smoothstep(0.,.55,abs(p.y-.45-p.x*.35)));
  vec3 day=mix(vec3(1.,.56,.2),vec3(.86,.42,.24),smoothstep(0.,.14,y));day=mix(day,vec3(.1,.32,.4),smoothstep(.08,.42,y));day=mix(day,vec3(.03,.1,.19),smoothstep(.35,.95,y));
  float s=max(dot(p,SUN),0.);day+=vec3(1.,.62,.25)*(pow(s,18.)*.4+pow(s,220.)*.8)+vec3(1.5,1.15,.65)*smoothstep(.9988,.9993,s);
  vec2 cu=p.xz/(y+.16)*1.1+TIME*.01;cu+=.55*vec2(n(cu*1.3+3.),n(cu*1.3+9.));
  float cl=n(cu)*.42+n(cu*2.1)*.27+n(cu*4.3)*.16+n(cu*8.7)*.1+n(cu*17.)*.05,cs=n((cu+SUN.xz*.12)*2.1)*.27+n(cu+SUN.xz*.12)*.42;
  float dens=smoothstep(.47,.74,cl)*smoothstep(.015,.16,p.y);
  vec3 cc=mix(vec3(.45,.3,.38),vec3(1.05,.72,.5),clamp((cl-cs)*3.+.15+s*.35,0.,1.))+vec3(1.,.6,.25)*pow(s,10.)*.6;
  day=mix(day,cc,dens*.78);day=mix(day,day*vec3(.35,.4,.62),STORM);
  float open=1.-smoothstep(DAY*2.2-.35,DAY*2.2,1.+p.z);oCol=vec4(mix(night,day,open*step(.001,DAY)),1.);}`];
// The glow: keep what is bright, shrink it step by step, then add the steps back up.
shaders.bright = [FULL, HEAD + `in vec2 vUv;out vec4 oCol;uniform sampler2D uTex;void main(){vec2 t=1./vec2(textureSize(uTex,0));vec3 c=vec3(0.);float w=0.;
  for(int y=0;y<2;y++)for(int x=0;x<2;x++){vec3 a=texture(uTex,vUv+(vec2(x,y)*2.-1.)*t).rgb;if(!(a.r+a.g+a.b<1e5))a=vec3(0.);float k=1./(1.+max(a.r,max(a.g,a.b)));c+=a*k;w+=k;}
  c/=w;float l=dot(c,vec3(.2126,.7152,.0722));oCol=vec4(c*smoothstep(.75,1.25,l),l);}`];
shaders.down = [FULL, HEAD + `in vec2 vUv;out vec4 oCol;uniform sampler2D uTex;void main(){vec2 t=1./vec2(textureSize(uTex,0));vec3 c=texture(uTex,vUv).rgb*4.;
  for(int i=0;i<4;i++){vec2 o=vec2(i&1,i>>1)*2.-1.;c+=texture(uTex,vUv+o*t).rgb*2.+texture(uTex,vUv+vec2(o.x,0.)*t*(i>1?2.:0.)+vec2(0.,o.y)*t*(i>1?0.:2.)).rgb;}oCol=vec4(c/16.,1.);}`];
shaders.up = [FULL, HEAD + `in vec2 vUv;out vec4 oCol;uniform sampler2D uTex;uniform float uK;void main(){vec2 t=1./vec2(textureSize(uTex,0));vec3 c=texture(uTex,vUv).rgb*4.;
  for(int i=0;i<4;i++){vec2 o=vec2(i&1,i>>1)*2.-1.;c+=texture(uTex,vUv+o*t).rgb;c+=texture(uTex,vUv+(i==0?vec2(t.x,0.):i==1?vec2(-t.x,0.):i==2?vec2(0.,t.y):vec2(0.,-t.y))).rgb*2.;}oCol=vec4(c/16.*uK,1.);}`];
// The finished picture: glow, sun rays, the shockwave, film colours, soft corners and fine grain.
shaders.finish = [FULL, HEAD + `in vec2 vUv;out vec4 oCol;uniform sampler2D uTex,uBloom;uniform float uRays;uniform vec2 uSize;
  float r(vec2 p){return fract(sin(dot(p,vec2(12.9898,78.233)))*43758.5453);}
  vec3 film(vec3 c){c*=W[26].x/.6;c=mat3(.59719,.076,.0284,.35458,.90834,.13383,.04823,.01566,.83777)*c;
    c=(c*(c+.0245786)-.000090537)/(c*(.983729*c+.432951)+.238081);return clamp(mat3(1.60475,-.10208,-.00327,-.53108,1.10813,-.07276,-.07367,-.00605,1.07602)*c,0.,1.);}
  vec3 at(vec2 u){vec3 c=texture(uTex,u).rgb;if(!(c.r+c.g+c.b<1e5))c=vec3(0.);return c;}
  void main(){vec2 uv=vUv,d=(uv-W[27].xy)*vec2(uSize.x/uSize.y,1.);float l=length(d),v=W[26].w,band=0.;vec2 dir=d/max(l,1e-4);
  if(v>0.&&v<1.){float o=(l-v*1.7)/(.05+v*.1);band=exp(-o*o)*(1.-v);uv-=dir*band*.05*vec2(uSize.y/uSize.x,1.);}
  vec3 c=at(uv);if(band>.01){c.r=at(uv-dir*band*.006).r;c.b=at(uv+dir*band*.006).b;c+=vec3(.05,.5,.4)*band*.35;}
  c+=texture(uBloom,uv).rgb*W[26].y;
  if(uRays*W[26].z>.01){vec2 st=(W[27].zw-uv)/16.*.8,q=uv+st*r(uv+fract(TIME));float k=1.;vec3 a=vec3(0.);
    for(int i=0;i<16;i++){a+=min(texture(uBloom,q).rgb,vec3(1.5))*k;k*=.93;q+=st;}c+=a/16.*vec3(1.,.74,.42)*W[26].z*.5;}
  c=film(c);c=mix(c*12.92,1.055*pow(max(c,vec3(1e-5)),vec3(1./2.4))-.055,step(.0031308,c));
  vec2 e=vUv-.5;c*=1.-dot(e,e)*.55;c+=(r(vUv+fract(TIME*7.))-.5)*.022;oCol=vec4(c,1.);}`];
