#version 430
uniform vec2 viewSize;
uniform float T;uniform vec4 f[4];in vec2 uv;out vec4 outc;
const float TAU=6.2831853;
float hash(vec2 s){vec3 a=fract(s.xyx*.1031);a+=dot(a,a.yzx+33.33);return fract((a.x+a.y)*a.z);}
float line(float k,float b){return 1.-smoothstep(b,b+max(.75,fwidth(k)*.84),abs(k));}
float grid(float a,float b){return abs(fract(a/b+.5)-.5)*b;}
float ring(vec2 p,float r,float t){return line(length(p)-r,t);}
float heartDistance(vec2 p) {
    p.x = abs(p.x);
    if (p.y + p.x > 1.) return length(p-vec2(.25,.75))-.3535534;
    vec2 cleft=p-vec2(0.,1.);
    vec2 side=p-.5*max(p.x+p.y,0.);
    return sqrt(min(dot(cleft,cleft),dot(side,side)))*sign(p.x-p.y);
}
float ribbon(float d,float width) {
    return 1.-smoothstep(width,width+max(fwidth(d),.001),abs(d));
}
vec3 heartbeatField(vec2 q, float clock, float travel) {
    vec2 p=vec2(q.x/435., .56-q.y/422.);
    float interval=1.04;
    float time=mod(clock,interval);
    float first=exp(-pow((time-.14)*18.,2.));
    float second=exp(-pow((time-.34)*18.,2.));
    float beat=first+.43*second;
    vec2 moving=p-vec2(0.,.51);
    vec2 organ=moving/(1.+.057*beat)+vec2(0.,.51);
    float d=heartDistance(organ);
    float core=1.-smoothstep(-.015,.007,d);
    float outerGlow=exp(-abs(d)*19.);
    float rim=ribbon(d,.007);
    float branches=pow(abs(cos(atan(moving.x,moving.y)*7.+5.*length(moving)-clock*.95)),12.);
    float scan=exp(-abs(organ.y-fract(clock*.36))*18.);
    float radius=length(moving*vec2(1.,.87));
    vec3 color=mix(vec3(.034,.006,.030),vec3(.16,.014,.054), exp(-pow(radius*1.32,2.)));
    vec3 heat=vec3(1.16,.076,.17);
    color+=heat*outerGlow*(.11+.11*beat);
    color+=heat*core*(.19+.08*beat+.22*scan+.15*branches)*(.49+.51*exp(-radius));
    color+=vec3(1.2,.45,.33)*(rim*(.61+.29*beat));
    color+=vec3(.35,.010,.073)*core*exp(-abs(organ.y-.55)*3.2)*(.30+.37*beat);
    // Offset outlines sit on separate panes in front of the core.
    for(int layer=0; layer<3; ++layer) {
        float depth=float(layer)+1.;
        vec2 shift=vec2(.013*depth*sin(clock*.55+depth*.49),-.017*depth);
        float spacing=1.08+.101*depth+.022*sin(travel*2.1+depth);
        vec2 glass=(moving+shift)/spacing+vec2(0.,.51);
        float barrier=heartDistance(glass);
        float face=1.-smoothstep(-.004,.004,barrier);
        float wire=ribbon(barrier,.0033);
        float bevel=exp(-abs(barrier)*68.);
        float pat=.36+.64*pow(.5+.5*cos(atan(moving.x,moving.y)*(16.+depth*9.)-clock*.85),2.);
        float movingLight=exp(-pow((glass.y-.11-.88*fract(clock*.30+.09*depth))*10.,2.));
        color=mix(color,vec3(.14,.035,.129),face*(.034+.045*depth));
        color+=mix(vec3(.97,.38,.39),vec3(.77,.27,.57),depth*.24)*((wire*.62+bevel*.12)*pat+movingLight*wire*.30);
        float glare=exp(-pow((glass.x+glass.y*.52-.30*sin(clock*.52+depth))*17.,2.));
        color+=vec3(.48,.061,.19)*face*glare*depth*.038;
    }
    // A double heartbeat travels across the front pane.
    float u=(fract((q.x+clock*421.)/552.)-.56)*552.;
    float ecg=37.*exp(-pow((u+33.)*.079,2.))-63.*exp(-pow((u+15.)*.108,2.))
             +99.*exp(-pow(u*.134,2.))-31.*exp(-pow((u-15.)*.085,2.))+15.*exp(-pow((u-66.)*.043,2.));
    float signal=abs(q.y-36.-ecg);
    float sweep=exp(-pow((abs(q.x)-370.)/403.,2.));
    color+=vec3(1.12,.23,.28)*sweep*(ribbon(signal,1.25)*.36+exp(-.21*signal)*.23);
    vec2 cells=vec2(q.x+clock*9.,q.y-clock*6.)/31.;
    float particle=hash(floor(cells));
    float point=exp(-length(fract(cells)-vec2(.37,.68))*22.);
    color+=vec3(.92,.32,.40)*point*step(.91,particle)*(.28+.21*sin(clock*2.+particle*57.));
    return color;
}

vec4 divineEye(vec2 q,float clock,float progress,float opacity){
    vec2 pos=vec2(q.x/680.,(q.y+4.)/680.);
    float close=1.-smoothstep(.62,2.90,clock);
    float opening=(.385*close+.0021)*pow(max(0.,1.-pos.x*pos.x),.70);
    float edge=abs(pos.y+.022*(1.-pos.x*pos.x))-opening;
    float visible=(1.-smoothstep(-.004,.005,edge))*(1.-smoothstep(.987,1.,abs(pos.x)));
    float radius=length(pos+vec2(0.,.017));
    float theta=atan(pos.y+.017,pos.x);
    float iris=1.-smoothstep(.296,.314,radius);
    float pupil=1.-smoothstep(.106,.116,radius);
    float fib=pow(.5+.5*cos(83.*theta+sin(theta*13.)*2.8+radius*31.),2.2);
    float fibers=fib*.64+.36*cos(222.*theta+radius*45.)*.5+.16;
    vec3 red=mix(vec3(.23,.020,.035),vec3(.86,.205,.054),max(0.,fibers)*.78);
    float light=(.65+.35*sin(theta+.7));
    red*=light*(.69+.31*smoothstep(.107,.269,radius));
    red+=vec3(.95,.47,.16)*exp(-abs(radius-.151)*66.)*.17;
    red*=1.-.65*exp(-abs(radius-.298)*48.);
    vec3 sclera=mix(vec3(.59,.43,.45),vec3(.98,.965,.951),exp(-abs(pos.x)*.41)*smoothstep(-.012,.20,-edge));
    vec3 color=mix(sclera,mix(red,vec3(.021,.010,.029),pupil),iris);
    vec2 reflection=pos-vec2(-.077,-.108);
    color+=vec3(1.04,.92,.72)*exp(-dot(reflection*vec2(19.,72.),reflection*vec2(19.,72.)))*iris*.91;
    float lid=(1.-smoothstep(.0025,.0087,abs(edge)))*(1.-smoothstep(.982,1.014,abs(pos.x)));
    float lineFade=1.-smoothstep(2.95,3.68,clock);
    color=mix(color,vec3(.126,.021,.078),lid*.89);
    return vec4(color,max(visible,lid*.87)*opacity*lineFade);
}

void main(){vec2 xy=uv*vec2(1920.,816.),q=(xy-f[0].yz)/f[0].w;float t=f[1].x,e=f[1].y,j=f[1].z,k=f[1].w;
int mode=int(f[0].x);if(mode==13)q.x*=viewSize.x/1920.;float r=length(q);float a=atan(q.y,q.x)/TAU+.5;vec3 C=f[2].rgb;float alpha=f[2].a;
if(mode==1){
 // The circular white bridge. Project the walls, deck seams, and illuminated ribs onto separate planes.
 vec3 blue=vec3(.35,.5,.66),ink=vec3(.125,.23,.346),ice=vec3(.87,.961,1.),milk=vec3(.999,1.,1.);float y=q.y;vec2 p=vec2(q.x,y+126.);float depth=abs(p.y);float x=atan(p.x/1140.)+.02*t;float xw=grid(x,.19);
 vec3 wall=mix(ice,milk,exp(-depth*.0035));wall-=vec3(.25,.19,.128)*(.25*line(xw*1150.,2.)+.26*line(xw*1150.-7.,.65));wall-=smoothstep(.073,.092,xw)*.036;
 wall+=vec3(.16)*exp(-pow((xw-.067)*104.,2.));wall=mix(wall,milk,.89*exp(-abs(p.x)*.002));
 float bottom=207./cos(x-t*.02);float rib=line(depth-bottom,3.)+.55*line(depth-bottom+9.,.9);wall=mix(wall,blue,.6*rib);wall+=.11*exp(-abs(depth-bottom+20.)*.04);
 if(depth>bottom){vec2 h=vec2(1560.*p.x/depth,1560.*1220./depth-3550.); float l=length(h);float ang=atan(h.y,h.x)+t*.05;
 float z=grid(ang,TAU/32.)*l;
 float panel=grid(l,350.);float band=abs(l-1550.);vec3 floor=mix(vec3(.845,.902,.957),milk,smoothstep(0.,.16,grid(ang,.3927)));floor=mix(floor,milk,.46);floor-=.16*(line(panel,1.55)+line(z,1.55)*smoothstep(700.,1030.,l));
 floor=mix(floor,ink,.87*(1.-smoothstep(33.,37.,band)));floor+=vec3(.58,.88,1.)*line(band,4.);floor=mix(floor,blue,.72*line(band-64.,4.));floor=mix(floor,ice,smoothstep(3400.,7500.,l));
 floor=mix(floor,ink,.26*exp(-l*l*.00000156));wall=mix(milk,floor,smoothstep(bottom,bottom+50.,depth));}
 float wheel=length(p*vec2(.83,1.));float turn=atan(p.y,p.x)+t*.068;float rails=line(wheel-378.,7.)+.58*line(wheel-393.,1.)+.84*line(wheel-450.,.7);
 float rail2=line(wheel-427.,2.)*step(.06,grid(turn,.392699));float teeth=step(.012,grid(turn,.02618))*line(wheel-414.,6.);
 wall=mix(wall,blue,.39*rails+.21*teeth);wall=mix(wall,vec3(.98,.28,.103),.6*rail2);wall+=.086*exp(-abs(wheel-368.)*.17);wall=mix(wall,milk,.51*exp(-abs(y+90.)*.003));C=wall;
}
if(mode==2){float angle=a+t*.013;float co=angle*120.;float h=grid(co,1.);float s=line(r-305.,1.)+line(r-293.,.4)+line(r-209.,.4)+.4*line(r-335.,.45);
 s+=line(r-315.,4.+8.*step(.86,fract((co+.5)/6.+.916)))*line(h*10.,.37);
 s+=line(r-277.,3.)*step(.23,fract(a*4.+t*.08))*step(.05,fract(a*32.+t*.64));s+=line(r-217.,1.5)*step(.9,fract(a*8.-t*.22));
 s+=line(r-336.,6.)*line(grid((a-t*.018)*8.,1.)*10.,.072);s+=line(r-192.,.5)*step(.48,fract(a*2.-t*.045));s+=line(min(abs(q.x),abs(q.y)),.45)*smoothstep(206.,225.,r)*(1.-smoothstep(334.,387.,r));alpha*=min(1.,s);}
if(mode==3){float sector=TAU/8.;float b=grid(a*TAU+sector*.5,sector);float l=r*cos(b);float pos=mod(log(max(l,2.)/214.)/log(1.195)+t,18.);float w=grid(pos,1.);float o=.22*exp(-w*14.)+line(w*202.,.8);o+=.74*exp(-w*92.);o+=.09*fract(pos);o*=smoothstep(19.,70.,l);C=vec3(1.,.197,.02)*o*1.9+vec3(1.,.85,.53)*o*o+vec3(.115,.003,.015);C+=vec3(.39,.045,.02)*exp(-abs(q.y)*.024)*e;alpha*=k==1.?min(1.,.85*o):1.;}
if(mode==4){float s=length(q/vec2(1.,e));alpha*=exp(-s*.006)*.53+.65*exp(-s*.02)+.72*exp(-s*.072);}
if(mode==5){float p=1.-smoothstep(e,j,abs(q.y));alpha*=p;}
if(mode==6){float u=uv.x+uv.y*.58;float m=mix(-.09,1.75,t);alpha*=smoothstep(m-.132,m-.084,u)*(1.-smoothstep(m+.022,m+.042,u));}
if(mode==7){float z=0.;for(int i=0;i<6;i++){float l=fract(.17*float(i)+t*.17);vec2 p=q/(2.+l*479.)*6.;vec2 u=fract(p)-.5;float n=hash(floor(p));float d=length(u)*l*37.;z+=smoothstep(0.,.2,l)*(1.-smoothstep(.56,1.,l))*(.2*exp(-d*.6)+1.-smoothstep(.0,.6,d))*step(.61,n);}alpha*=min(1.,z);}
if(mode==8){float m=exp(-pow(q.y*.0021,2.));float l=fract(q.y/44.);float z=step(.969,l);float v=line(grid(q.x,44.),.39);alpha*=(.1*(v+z)+.25*v*line(grid(q.y,44.),4.)+.25*z*line(grid(q.x,44.),4.))*m;}
if(mode==9){float y=q.y;float w=max(0.,1.-abs(q.x)/900.);float u=mod(q.x+T*414.,470.)-235.;float yr=sin(u*.065)*exp(-abs(u)*.018)*43.+sin(u*.149)*exp(-abs(u)*.034)*105.;alpha*=min(1.,line(y-yr,1.35)+.6*exp(-.08*abs(y-yr)))*w;}
if(mode==10){float z=length(q/vec2(1.,e));float s=exp(-z*.003);alpha*=exp(-abs(z-260.)*.023)+.2*s;}
if(mode==11){alpha*=smoothstep(e,j,q.x);}
if(mode==13){outc=divineEye(q,t,e,alpha);return;}
if(mode==12){C=heartbeatField(q,t,e);alpha=1.;}
outc=vec4(C,clamp(alpha,0.,1.));}
