#version 430
in vec3 p,n,A,obj,localNormal,shipForward;in float occ,emit;flat in int joint;uniform int flatmap;uniform float T;uniform vec4 bay;uniform vec4 c[6];out vec4 outc;
float rand(vec2 s){vec3 a=fract(s.xyx*.1031);a+=dot(a,a.yzx+33.33);return fract((a.x+a.y)*a.z);}
// Armour colour comes from a single coarse and a single fine plate pattern.
float paintLayer(vec2 uv,float pitch,float groove) {
    vec2 tile=uv*pitch;
    tile.x+=.47*floor(tile.y);
    vec2 cell=fract(tile);
    vec2 footprint=max(fwidth(uv*pitch),vec2(.0008));
    vec2 edge=min(cell,1.-cell);
    vec2 seam=1.-smoothstep(vec2(groove*.49),vec2(groove)+footprint,edge);
    float fade=1.-smoothstep(.067,.33,max(footprint.x,footprint.y));
    float shade=.23*(rand(floor(tile))-.5)-.32*max(seam.x,seam.y);
    return 1.+fade*shade;
}

float armourLayers(vec3 surface,vec3 local,float distanceToEye) {
    vec3 sides=pow(abs(local),vec3(4.));
    sides/=max(dot(sides,vec3(1.)),.0001);
    float largePlate=dot(sides,vec3(paintLayer(surface.yz,.29,.012),
                                  paintLayer(surface.xz,.34,.013),
                                  paintLayer(surface.xy,.28,.012)));
    float closeSeams=paintLayer(vec2(surface.x+.37*surface.y,surface.z+surface.y),1.9,.025);
    return largePlate*mix(1.,closeSeams,.47*exp(-distanceToEye*.007));
}

// Organized strips of inset windows, sampled in local coordinates so they travel with the ship.
vec3 windowStrip(vec2 uv, float seed) {
    vec2 row=floor(uv);
    vec2 aa=clamp(fwidth(uv),vec2(.007),vec2(.48));
    uv.x+=.47*mod(row.y,2.);
    vec2 id=floor(uv);
    vec2 cell=abs(fract(uv)-.5);
    vec2 edges=vec2(1.)-smoothstep(vec2(.226,.107)-aa*.24,vec2(.226,.107)+aa*.64,cell);
    float gap=step(.93,mod(id.x+id.y*2.,8.));
    float pattern=step(.44,rand(id+seed))*gap;
    float fade=1.-smoothstep(.19,.61,max(aa.x,aa.y));
    return mix(vec3(.76,1.20,1.57),vec3(1.62,1.18,.64),step(.76,rand(id+2.*seed)))
           * edges.x*edges.y*pattern*fade;
}

vec3 organLight(vec3 normal,vec3 observer,vec3 surface,vec3 material,float pulse){
    vec3 n=normalize(normal), v=normalize(observer);
    float lightness=clamp(material.x,0.,1.);
    bool lumen=material.z>.65;
    vec3 red=mix(vec3(.29,.036,.096),vec3(.62,.074,.084),material.y);
    red=mix(red,vec3(.52,.061,.085),lightness);
    if(lumen)red=vec3(.077,.006,.020);
    float r=length(surface.xz);
    float threads=sin(surface.y*43.+.9*sin(surface.x*22.)+r*18.+surface.z*10.);
    float grain=sin(surface.x*311.+surface.z*277.)*sin(surface.y*377.+surface.z*192.);
    float low=sin(surface.x*9.6+surface.y*11.4)*sin(surface.z*12.8+surface.y*13.6);
    float filtr=1.-smoothstep(.016,.038,max(length(dFdx(surface)),length(dFdy(surface))));
    red*=1.+(.17*low+.021*threads*filtr+.033*grain*filtr)*(.38+.62*lightness);
    vec3 key=normalize(vec3(-.51,.68,.87));
    vec3 side=normalize(vec3(.90,-.27,.37));
    vec3 back=normalize(vec3(.38,.85,-.69));
    float main=max(dot(key,n),0.), fill=max(dot(side,n),0.), rim=pow(1.-max(dot(n,v),0.),2.45);
    float warm=pow(max(dot(normalize(key+v),n),0.),36.);
    float sheen=pow(max(dot(normalize(side+v),n),0.),19.);
    float edge=max(dot(back,n),0.)*rim;
    vec3 c=red*(.25+.81*pow(main,.71)+.28*fill);
    c+=vec3(1.36,.72,.63)*warm*(.30+.12*pulse);
    c+=vec3(.79,.32,.67)*sheen*.14+vec3(1.05,.15,.22)*edge*.67;
    c+=red*rim*vec3(.38,.095,.074)*(.43+.52*pulse);
    c+=vec3(.24,.011,.024)*lightness*pulse*(.35+.65*main);
    if(lumen)c*=.38;
    return c;
}

void main(){
if(int(c[4].w)==1 && c[4].z<=-1000.) {
    float formed=clamp(-c[4].z-1000.,0.,1.);
    if(formed<.999 && rand(vec2(obj.x*5.+obj.y*1.9,obj.z*6.+obj.y*2.8))>formed)discard;
}
if(int(c[4].w)==5){outc=vec4(organLight(n,c[0].xyz-p,obj,A,c[4].x),1.);return;}if(int(c[4].w)==6){
 vec3 N=normalize(n), V=normalize(c[0].xyz-p);
 vec3 L=normalize(vec3(-.43,.65,.69));
 float light=max(0.,dot(N,L));
 float rim=pow(1.-max(dot(N,V),0.),3.);
 float coat=pow(max(0.,dot(N,normalize(V+L))),39.);
 vec3 enamel=mix(vec3(.30,.013,.072),vec3(.99,.123,.247),light*.72+.14);
 enamel+=vec3(.69,.28,.29)*coat*.53+vec3(.50,.12,.27)*rim*.46;
 outc=vec4(enamel,1.);return;
}
if(int(c[4].w)==1 && c[4].z<=-1000. && rand(floor(obj.xz*3.4)+floor(obj.y*3.9))>clamp(-c[4].z-1000.,0.,1.)) discard;
if(flatmap>0){outc=vec4(1.);return;}if(int(c[4].w)==1){int id=joint;vec3 N=normalize(n),V=normalize(c[0].xyz-p);float d=length(c[0].xyz-p),z=abs(obj.z),x=obj.x,y=obj.y;
float nv=dot(N,V);if(nv<0.)N=-N;nv=abs(nv);vec3 L=normalize(vec3(.47,.73,-.54));float lam=dot(N,L),spec=max(0.,dot(reflect(-L,N),V));
vec3 white=vec3(.81,.86,.99),red=vec3(.8,.155,.09),gold=vec3(.99,.61,.17),steel=vec3(.455,.493,.644),dark=vec3(.162,.174,.235),coral=vec3(.85,.305,.175);
vec3 A=steel;
if(id==1||id==2){ A=(z>44.?steel:white*.81);if(y<-4.)A=dark;if(z>60.&&x>57.)A=red;if(z>47.&&z<50.)A=gold;if(z<20.)A=(y>6.?white:steel*.66);if(abs(x-55.)<.45)A=gold;}
else if(id==3){A=z>66.?steel:steel*.64;if(z>70.&&x<36.)A=red;if(x<28.)A=gold;}
else if(id==4){A=coral;}
else if(id<13){A=(id==6||id==8||id==9||id==11)?dark:white;}
else if(id<16){A=mix(white,steel,.42);if(id==15||y<-7.8)A=dark*1.55;if(abs(y+6.)<.5)A=gold;if(x< -35.)A=(y> -7.2?coral:white);if(x< -66.)A=dark*1.42;if(x< -83.)A=gold;}
else{A=dark*1.18;if(z<8.){A=y>-3.5?coral:steel;if(y< -8.)A=white*.85;if(y< -10.)A=red;if(z<1.6&&y> -4.)A=gold;}
else{A=y>0.?steel:dark*1.35;if(y>10.)A=white;if(y>6.&&y<7.)A=red;if(y< -9.5&&x>36.)A=gold;if(x<11.)A=white*.9;if(x>66.&&y<6.)A=red;}
if(id==17)A=z>11.?dark:steel; if(x>72.&&z<8.)A=red*.94;if(x>85.)A=dark*1.22;}
vec3 local=normalize(localNormal);
A*=armourLayers(obj,local,d);

// Broad directional illumination and cavity shading establish most of the contrast.
float night=c[1].w;
float coarseScatter=pow(max(0.,(lam+.32)/1.32),1.28);
float skyExposure=.48+.32*clamp(N.y*.5+.5,0.,1.);
float cavity=.32+.68*clamp(occ,0.,1.);
vec3 heavyFill=vec3(.43,.50,.62)*skyExposure;
vec3 broadKey=vec3(1.03,.91,.79)*coarseScatter*.77;
float rim=pow(1.-nv,2.8);
vec3 col=(A*(heavyFill+broadKey)+vec3(.008,.009,.013))*cavity;
// A softbox key and a cool edge strip show the curvature without mirror-hot glints.
float softbox=pow(spec,13.)*.175+pow(spec,3.7)*.055;
vec3 backLight=normalize(vec3(-.60,.48,.66));
float edgeRibbon=pow(max(dot(reflect(-backLight,N),V),0.),8.);
float chambers=.25+.75*pow(max(occ,0.),.75);
col+=mix(vec3(1.16,1.02,.86),vec3(1.09,.79,.68),night*.45)*softbox*chambers;
col+=mix(vec3(.40,.59,.85),vec3(.84,.39,.26),night*.66)*edgeRibbon*.185*chambers;
col+=vec3(.16,.22,.32)*rim*cavity*(.22+.33*abs(N.z));

// Large neutral fill from the nose direction reveals front-facing armour.
vec3 forward=normalize(shipForward);
float frontal=smoothstep(.36,.91,dot(V,forward));
float bounce=frontal*(.24+.76*pow(nv,.86));
col+=A*vec3(.65,.72,.79)*bounce*(.50+.50*cavity);
col+=vec3(.142,.165,.194)*frontal*pow(nv,1.7)*cavity*.56;

vec3 facings=pow(abs(local),vec3(4.));
facings/=max(dot(facings,vec3(1.)),.0001);
vec3 upperWindows=windowStrip(vec2(obj.x*.68,obj.z*.67),41.);
vec3 sideWindows=windowStrip(vec2(obj.x*.91,obj.y*1.48),76.);
vec3 bowWindows=windowStrip(vec2(obj.z*1.06,obj.y*1.39),112.);
float upperDeck=(.76+.24*step(0.,local.y))*mix(.64,1.,smoothstep(15.,51.,z));
float sideDeck=.60+.40*smoothstep(-6.,3.,y);
vec3 emitWindows=upperWindows*(facings.y*upperDeck)+sideWindows*(facings.z*sideDeck)+bowWindows*(facings.x*.72);
col=mix(col,col*vec3(.81,.68,.71)+A*vec3(.16,.065,.034)*max(0.,-N.y),night*.45);
col+=emitWindows*(.94+.16*night)*(.52+.48*cavity);

// Soft neutral fill in the red environment keeps detail in the dark hull plating.
col+=A*vec3(.24,.26,.29)*night*cavity*(.52+.41*max(N.y,0.));
float aerialHaze=.000077*night;
col=mix(col,mix(vec3(.89,.965,1.),vec3(.72,.08,.17),night),1.-exp(-d*aerialHaze));
if(c[4].x>=1. && c[4].x<1000.){col+=vec3(.24,.078,.034)*rim+vec3(.064,.024,.017);}
if(c[4].x<1000. && c[4].z>0.){float h=abs(x-c[4].z*230.+110.);col+=vec3(.28,1.2,1.6)*exp(-h*.5);}
if(c[4].x<1000. && c[4].z<0. && c[4].z>-1000.){
 float limit=89.+c[4].z*99.;if(obj.z>limit)discard;
 col=mix(col,vec3(.04,.23,.35)+col*vec3(.27,.42,.5),min(1.,-c[4].z*1.4));col+=vec3(.12,.92,1.)*exp(-abs(obj.z-limit)*2.);
}
float rimRed=clamp(night+(c[4].x<1000.?c[4].x*.34:0.),0.,1.);
col+=vec3(.29,.15,.092)*rimRed*(.095+.24*rim)*(.59+.41*abs(N.z));
if(bay.x>.001){
 vec3 cold=vec3(.22,.65,1.);
 vec3 warm=vec3(.95,.46,.20);
 float beam=exp(-pow((obj.x-mix(97.,-143.,smoothstep(.04,1.48,bay.w)))/16.,2.));
 float intake=pow(max(0.,-dot(N,forward)),2.);
 vec3 dock=col*mix(vec3(.43,.50,.64),vec3(.82,.86,.92),bay.z);
 dock+=cold*(rim*.28+beam*.47+max(N.y,0.)*.085)+warm*(.14*intake*bay.z+.18*rim*bay.z);
 col=mix(col,dock,bay.x);
}
outc=vec4(col,1.);return;}
vec3 V=normalize(c[0].xyz-p);float d=length(c[0].xyz-p);vec3 N=normalize(n);if(dot(N,V)<0.)N=-N;float nv=max(.0,dot(N,V));float nt=c[1].w;int mode=int(c[4].w);vec3 al=A;
vec3 L=normalize(vec3(.51,.75,-.4));float nl=dot(N,L);vec3 reflection=reflect(-V,N);float sp=max(0.,dot(reflection,L));float rim=pow(max(0.,1.-nv),3.1);float AO=clamp(occ,.0,1.);
if(mode==3 && joint==1){
 vec3 v=normalize(obj);vec3 y=v.yzx;float t=T*.72;float value=0.;float amp=.63;
 for(int i=0;i<5;i++){
  y+=.38*sin(2.1*y.zxy+t)+.34*cos(2.8*y.yzx-t*.71);y=y.yzx*1.51;
  float heat=abs((sin(y.x+y.z*.4-t*.7)+cos(y.y*1.47+t))*1.15);
  value+=amp/(.56+heat*heat*5.8);amp*=.63;
 }
 float f=pow(1.-nv,1.33);float i=pow(max(0.,value-.36),1.8)*.87+.37*f;
 outc=vec4(vec3(.51,.016,.015)+vec3(2.1,.48,.035)*i+vec3(.84,.67,.27)*pow(i,2.)+vec3(1,.75,.261)*rim,1.);return;
}
if(emit<-.5){
 vec3 skin;
 if(emit> -1.5){
   float blush=exp(-pow(abs(abs(obj.z)-6.45)/3.,2.)-pow(abs(obj.y-120.97)/1.4,2.));float lit=.65+.25*smoothstep(-.24,.39,nl)+.10*max(0.,nl);
   skin=mix(vec3(1.,.76,.69),vec3(1.,.878,.812),lit);skin*=lit*(.7+.31*AO);skin+=vec3(.085,.021,.015)+blush*vec3(.044,-.095,-.083);skin+=pow(sp,78.)*.15+vec3(.42,.25,.14)*rim;
 }else if(emit> -2.5){
   vec2 q=vec2(abs(obj.z)-4.94+.15*sin(1.82*T)*sign(obj.z),obj.y-123.96);float z=length(q*vec2(.69,.57));float a=atan(q.y,q.x);
   vec3 iris=mix(vec3(.04,.86,.98),vec3(.022,.055,.17),smoothstep(-1.3,1.3,q.y));
   iris+=vec3(.09,.53,.82)*(.5+.5*sin(49.*a+sin(20.*z)*.7)*sin(a*21.))*smoothstep(.38,.72,z)*.62;
   iris*=1.-smoothstep(.74,.966,z)*.83;iris=mix(vec3(.016,.021,.072),iris,smoothstep(.36,.433,z));
   iris+=vec3(.27,.96,1.)*.91*exp(-abs(z-.51)*40.)+.28*exp(-abs(z-.82)*54.);
   skin=mix(iris,mix(vec3(.99,.995,1.),vec3(.45,.43,.62),smoothstep(.57,1.69,q.y)),smoothstep(.952,1.02,z));
   q.x*=sign(obj.z);skin+=vec3(1.44)*exp(-pow(length(q-vec2(-.51,.6))*2.79,4.))+vec3(.72,1.,1.)*exp(-pow(length(q-vec2(.5,-.75))*5.,2.));skin+=vec3(.12,.4,.53)*exp(-abs(q.y-.37-.08*q.x)*48.);
 }else{
   float strands=sin(dot(obj,vec3(12.2,1.7,33.))+sin(obj.y)*2.);float hh=sin(obj.y*.13+obj.z*.086);float shine=pow(max(0.,.5+.5*cos(22.*N.y+1.8*hh)),4.);skin=al*(.54+.48*max(0.,nl)+.13*strands)+vec3(.106,.156,.24)*shine*max(0.,nl)+vec3(.255,.44,.79)*rim;skin*=.32+.82*AO;skin+=vec3(.054,.09,.21)*exp(-pow(abs(obj.y-133.+1.1*sin(obj.z*.64))*.82,2.));
 }outc=vec4(skin,1.);return;}
vec3 ambient=vec3(.23,.294,.428)+max(N.y,0.)*.33+max(-N.y,0.)*.16;vec3 light=vec3(1.18,1.05,.91)*(smoothstep(-.09,.18,nl)*.27+max(nl,0.)*.37);
float bands=pow(max(.0,1.-abs(reflection.y-.41)),38.)+.36*pow(max(.0,1.-abs(reflection.x+.74)),60.);vec3 steel=vec3(.09,.16,.25)*bands+.69*pow(sp,83.)+.22*pow(sp,16.);
vec3 col=(al*(ambient+light)+steel+rim*vec3(.18,.32,.45)+.025)*(.04+.99*AO);
if(mode==3){float glow=1.-smoothstep(4.,24.,length(p));float k=dot(N,normalize(-p));col=col*vec3(.56,.67,.86)+vec3(.95,.204,.028)*glow*(.47+.53*cos(T*4.)*.27)*max(.0,k+.59);col+=vec3(.17,.58,1.)*rim*.33;col=mix(col,col*vec3(1.29,.55,.27)+vec3(.21,.01,.01),c[4].x*.7);}
if(mode==2){col*=1.1;col+=vec3(.11,.49,.92)*max(0.,N.x)*exp(-.034*abs(p.y-88.))*.47;}
if(emit>0.){col=mix(col,al*max(emit,1.),min(1.,emit));if(emit>2.)col*=.87+.13*sin(T*6.+p.x*.53);}
if(mode==3)col=mix(col,vec3(.16,.43,.66),1.-exp(-d*.004));outc=vec4(col,1.);}
