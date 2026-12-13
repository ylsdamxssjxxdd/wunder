#version 430
uniform vec2 viewSize;
in vec2 uv;
uniform vec4 c[6];
uniform sampler2D mask;
uniform vec4 bay; // blend, door X, aperture, cue time
uniform vec4 launch; // corridor blend, axis height, axis lateral, panorama blend
out vec4 outc;
vec4 hex(vec2 p) {vec2 k=vec2(1.,1.73205);vec2 a=mod(p,k)-k*.5,b=mod(p-k*.5,k)-k*.5;vec2 q=dot(a,a)<dot(b,b)?a:b;return vec4(q,p-q);}
// Aperture geometry inspired by the branching core and nested collars in reference 103.
vec3 sanctum(vec2 p,float passage) {
    float r=max(length(p),.0003), a=atan(p.y,p.x);
    float run=max(passage-1.,0.);
    float z=-log(r)*2.38+run*7.1;
    float ridge=abs(fract(z+.16*sin(a*3.))-.5);
    float ribs=exp(-ridge*46.)*.74+exp(-ridge*14.)*.29;
    float cuts=.47+.53*smoothstep(-.59,-.04,cos(a*16.+1.26*sin(z*.83)));
    float rays=pow(.5+.5*cos(a*52.+z*.7),25.);
    float forks=0.;
    for(int k=1;k<=4;k++){
        float f=float(k);
        float arms=6.*f+2.;
        float veer=.68*sin(r*(11.+2.*f)+f*.92)+.52*sin(r*33.+f*3.+a*4.);
        float tine=abs(sin(a*arms+veer+f));
        forks+=exp(-tine*(37.+f*14.))*smoothstep(.073,.18,r)*exp(-abs(r-.17)*3.9)/f;
    }
    float crown=exp(-abs(r-1.)*30.);
    float halo=exp(-abs(r-.94)*22.);
    float fissure=(.20+.80*pow(.5+.5*cos(a*8.+1.7*cos(a*3.)),7.))*exp(-r*1.65)*(1.-smoothstep(.12,.29,r));
    vec3 amber=vec3(1.08,.60,.24);
    vec3 rgb=vec3(.079,.011,.024)*(1.+.45*cos(z*.9+a*3.));
    rgb+=amber*(.84*forks+.39*fissure+ribs*cuts*(.25+.45*smoothstep(.08,.95,r))+.075*rays+.41*crown+.19*halo);
    rgb+=vec3(.080,.14,.22)*exp(-abs(r-.18)*26.)*pow(.5+.5*cos(a*9.+z*.12),5.);
    rgb*=1.-.9*exp(-r*26.);
    return rgb;
}
// Analytic seam coverage in world space. At sub-pixel scale the pattern converges to its mean.
float hexJoint(float seam, float footprint) {
    float width=clamp(footprint*.69,.001,.24);
    float joint=(clamp((.014-seam)/width+.5,0.,1.)+clamp((.014+seam)/width+.5,0.,1.))-1.;
    return mix(joint,.055,smoothstep(.138,.465,footprint));
}

// The passage is anchored above the flight path. Its caps and cylindrical wall share world coordinates.
vec3 ascendTube(vec3 eye, vec3 ray, vec3 worldColor) {
    float base=c[2].w+c[4].x-2000.;
    float roof=base+475.;
    vec2 center=c[4].yz;
    float radius=261.;
    vec2 fromAxis=eye.xz-center;
    if (eye.y>roof+.01) return worldColor;
    float start=0.;
    if (eye.y<base) {
        if (ray.y<=.005) return worldColor;
        start=(base-eye.y)/ray.y;
    }
    vec2 mouthPosition=fromAxis+start*ray.xz;
    float mouthRadius=length(mouthPosition)/radius;
    float edge=max(fwidth(mouthRadius)*.9,.0018);
    float mouth=1.-smoothstep(1.-edge,1.+edge,mouthRadius);
    float bloom=exp(-abs(mouthRadius-1.)*47.)*.64+exp(-abs(mouthRadius-1.044)*97.)*.38;
    float exterior=float(eye.y<base);
    if (mouth<.0001) return worldColor+vec3(.65,.29,.085)*bloom*exterior;

    float aa=max(dot(ray.xz,ray.xz),.000001);
    float bb=dot(ray.xz,fromAxis);
    float cc=dot(fromAxis,fromAxis)-radius*radius;
    float discriminant=max(bb*bb-aa*cc,0.);
    float wall=max((-bb+sqrt(discriminant))/aa,start);
    bool up=ray.y>0.;
    float cap=abs(ray.y)<.0001 ? 1.e7 : max(start,((up ? roof : base)-eye.y)/ray.y);
    bool reachCap=cap<wall;
    vec3 impact=eye+ray*min(cap,wall);
    vec2 polar=impact.xz-center;
    float azimuth=atan(polar.y,polar.x);
    float y=(impact.y-base)/475.;
    vec3 inside;
    if(reachCap){
        float r=length(polar)/radius;
        if(up){
            float ribs=exp(-abs(r-.92)*61.)*.51+exp(-abs(r-.81)*45.)*.21;
            float marks=pow(.5+.5*cos(azimuth*42.),10.)*exp(-abs(r-.865)*63.);
            inside=vec3(.69,.051,.139)+vec3(.58,.22,.11)*(ribs+.25*marks);
        }else inside=vec3(.98);
    }else{
        float slabs=y*10.+.085*cos(azimuth*6.);
        float ribDistance=abs(fract(slabs+.5)-.5);
        float span=max(.0016,fwidth(slabs));
        float rib=1.-smoothstep(.020,.024+span,ribDistance);
        float glow=exp(-ribDistance*12.);
        float innerRail=pow(.5+.5*cos(azimuth*36.+y*8.),18.);
        float branch=exp(-abs(sin(azimuth*9.+y*4.+.45*sin(y*31.)))*33.);
        float ports=pow(.5+.5*cos(azimuth*57.),16.)*exp(-abs(fract(slabs+.5)-.18)*33.);
        inside=vec3(.095,.015,.027)+vec3(1.06,.43,.129)*(rib*.7+glow*.29+innerRail*.23+branch*.13+ports*.31);
        inside=mix(inside,vec3(.67,.052,.134),smoothstep(.82,1.,y)*.53);
    }
    float dissolve=smoothstep(roof-110.,roof,eye.y);
    vec3 tunnel=mix(worldColor,inside,mouth)+vec3(.68,.255,.061)*bloom*exterior;
    return mix(tunnel,worldColor,dissolve);
}

// The camera looks down a faceted optical corridor. Its crosspieces stay fixed in world X.
vec3 launchCorridor(vec3 ground, vec3 eye, vec3 ray) {
    const vec2 stretch=vec2(108.,158.);
    vec2 cross=(eye.yz-vec2(launch.y,launch.z))/stretch;
    vec2 slope=ray.yz/stretch;
    float a=max(dot(slope,slope),1.e-9);
    float b=dot(cross,slope);
    float det=b*b-a*(dot(cross,cross)-1.);
    float run=clamp((-b+sqrt(max(det,0.)))/a,0.,18000.);
    float valid=smoothstep(-.018,.16,ray.x);
    float farFade=exp(-run/3500.)*valid;
    vec2 anglePoint=cross+slope*run;
    float theta=atan(anglePoint.y,anglePoint.x+1.e-7);
    float facets=theta*1.9098593;
    float ribs=abs(fract(facets+.5)-.5);
    float ribAA=max(.008,fwidth(facets));
    float rail=1.-smoothstep(.018,.036+ribAA*.52,ribs);
    float x=eye.x+ray.x*run+c[3].w;
    float span=x/81.;
    float ring=abs(fract(span+.5)-.5);
    float w=min(.13,max(.005,fwidth(span)));
    float bright=1.-smoothstep(.006,.021+w*.84,ring);
    float echo=1.-smoothstep(.006,.016+w*.66,abs(ring-.064));
    float pulse=exp(-ribs*17.)*(1.-smoothstep(.036,.094,ring));
    float ringCover=smoothstep(.56,.91,cos(facets*6.2831853));
    float innerLight=exp(-run/860.);
    vec3 color=mix(vec3(.92,.975,1.),vec3(.195,.40,.64),(.23+.70*innerLight)*valid);
    color+=vec3(.25,.46,.61)*exp(-ribs*6.)*innerLight*.23;
    color=mix(color,vec3(.61,.96,1.),farFade*max(bright*.79,rail*.71));
    color+=vec3(.15,.59,.79)*farFade*(.18*echo+.27*pulse+.11*ringCover*bright);
    return mix(ground,color,launch.x*valid);
}

float trackLine(float x,float width){
    return 1.-smoothstep(width,width+max(fwidth(x),.02),abs(x));
}

float bayBrace(vec3 eye,vec3 ray,vec3 mid,vec3 extent){
    vec3 safeRay=sign(ray+1.e-8)*max(abs(ray),vec3(.00001));
    vec3 a=(mid-extent-eye)/safeRay;
    vec3 b=(mid+extent-eye)/safeRay;
    vec3 entry=min(a,b), last=max(a,b);
    float t=max(max(entry.x,entry.y),entry.z);
    return t>0. && t<min(min(last.x,last.y),last.z)?t:1.e5;
}

vec3 launchBay(vec3 outside,vec3 eye,vec3 ray){
    float door=bay.y;
    vec2 axis=vec2(96.,0.);
    vec2 sides=vec2(140.,132.);
    vec2 cross=eye.yz-axis;
    vec2 safeRay=sign(ray.yz+1.e-9)*max(abs(ray.yz),vec2(.00001));
    vec2 walls=(sign(safeRay)*sides-cross)/safeRay;
    float exitX=(door-eye.x)/max(.001,ray.x);
    float wallDepth=min(walls.x,walls.y);
    bool hatch=exitX<wallDepth && ray.x>.001;
    float depth=max(0.,min(hatch?exitX:wallDepth,3000.));
    vec3 at=eye+ray*depth;
    float across=at.z;
    float height=at.y-axis.x;
    float x=at.x-door;
    float wash=smoothstep(.04,.96,bay.z)*exp(-max(0.,-x)/168.);
    vec3 steel=vec3(.028,.047,.074);
    vec3 cold=vec3(.17,.67,1.);
    vec3 amber=vec3(1.,.48,.19);
    float braceZ=(109.+73.*bay.z);
    vec3 mid=vec3(door-121.,39.-12.*bay.z,braceZ);
    vec3 ext=vec3(14.,10.,23.);
    float arm=min(bayBrace(eye,ray,mid,ext),bayBrace(eye,ray,mid*vec3(1.,1.,-1.),ext));
    if(arm<depth){
        vec3 hit=eye+ray*arm;
        float stripe=trackLine(fract((hit.x+.77*hit.z)*.18)-.5,.12);
        float sill=trackLine(hit.y-mid.y-8.5,1.15);
        vec3 clampMetal=steel*2.45+cold*sill*.32+amber*stripe*.37*(1.-bay.z);
        return mix(outside,clampMetal+cold*.14*wash,bay.x);
    }
    if(hatch){
        float corner=max(0.,abs(height)-83.)*.5;
        float seam=abs(across)-max(.34,bay.z*131.-corner);
        float inside=1.-smoothstep(-1.,1.,seam);
        float fan=exp(-dot(vec2(height*.010,across*.006),vec2(height*.010,across*.006)));
        vec3 daylight=mix(vec3(.42,.72,.93),vec3(1.26,1.23,1.15),fan);
        float armor=step(2.,mod(height+67.+abs(across)*.64,33.));
        float bolt=trackLine(abs(across)-114.,1.4)*step(.74,fract((height+160.)/19.));
        vec3 panel=steel*(1.1+armor*.47)+cold*.20*bolt;
        float strut=trackLine(abs(across)-117.,2.5)*.16+trackLine(abs(height)-109.,1.4)*.24;
        panel+=cold*strut;
        panel+=mix(cold,amber,.25)*exp(-abs(seam)*.12)*(.24+.48*bay.z);
        return mix(outside,mix(panel,daylight,inside),bay.x);
    }
    bool horizontal=walls.x<walls.y;
    float face=horizontal?across:height;
    float wrap=fract((x+34.)/79.);
    float brace=1.-smoothstep(.055,.079,min(wrap,1.-wrap));
    float facets=step(.09,fract(face*.079))*step(.065,wrap);
    float spec=exp(-abs(abs(face)-98.)*.079)+.46*exp(-abs(abs(face)-70.)*.044);
    float rail=trackLine(abs(face)-99.,1.16);
    float warning=trackLine(abs(face)-74.,.72)*(1.-smoothstep(.28,.63,wrap));
    float fastener=trackLine(abs(face)-115.,.85)*step(.92,wrap);
    vec3 side=steel*(.66+facets*.71-brace*.24)+cold*(.043+spec*.084+rail*.72+fastener*.28);
    side+=amber*warning*.35;
    side+=vec3(.35,.47,.53)*wash*(.28+.72*spec);
    side+=cold*trackLine(wrap-.095,.007)*(.075+.095*spec);
    return mix(outside,side,bay.x);
}

void main() {
    vec2 uvCam=(uv-.5)*viewSize/c[0].w;
    vec3 ray=normalize(c[3].xyz+c[1].xyz*uvCam.x+c[2].xyz*uvCam.y);
    float red=c[1].w;
    vec3 sky=mix(vec3(1.),vec3(.68,.044,.114),red);
    vec3 color=sky;
    // Evaluate derivatives before branching at the horizon, on stable world coordinates.
    float planeT=c[0].y/max(1.e-5,-ray.y);
    vec2 hit=c[0].xz+ray.xz*planeT;
    vec2 world=hit+vec2(c[3].w,c[5].w);
    vec2 cells=world/21.5;
    float footprint=max(length(dFdx(cells)),length(dFdy(cells)));
    vec4 tile=hex(cells);
    vec2 local=abs(tile.xy);
    float seam=.5-max(dot(local,vec2(.5,.8660254)),local.x);
    float joint=hexJoint(seam,footprint);
    vec3 tileWhite=vec3(.996,.998,1.)-max(0.,joint-.055)*vec3(.235,.205,.165);
    vec3 tileRed=vec3(.685,.051,.126)-max(0.,joint-.055)*vec3(.153,.027,.039);
    if (ray.y<0.) {
        vec3 ground=mix(tileWhite,tileRed,red);
        vec2 uvShadow=(hit+vec2(.107,-.09)*c[2].w-c[5].xy)/312.+.5;
        float penumbra=clamp(3.29+c[2].w*.06,4.52,6.5);
        float shadow=.57*textureLod(mask,uvShadow,penumbra).r+.30*textureLod(mask,uvShadow,penumbra+1.24).r+.13*textureLod(mask,uvShadow,penumbra+2.6).r;
        ground*=1.-shadow*.43*exp(-max(0.,c[2].w-24.)*.019);
        color=mix(sky,ground,smoothstep(0.,.0013,-ray.y));
    }
    float seaTone=.39*launch.w*smoothstep(.10,.91,1.-uv.y);
    color=mix(color,color*vec3(.85,.94,.97),seaTone);
    if(bay.x>.001) color=launchBay(color,c[0].xyz,ray);
    if(launch.x>.001) color=launchCorridor(color,c[0].xyz,ray);
    float phase=c[4].x;
    if(phase>1000.){
        color=mix(color,ascendTube(c[0].xyz,ray,color),smoothstep(1000.,1150.,phase));
    }else if(phase>0. && phase<1.){
        float planeX=1200.-1085.*phase;
        if(ray.x>.02){
            float travel=(planeX-c[0].x)/ray.x;
            vec3 impact=c[0].xyz+ray*travel;
            vec2 gate=(impact.zy-vec2(c[4].y,c[2].w+32.))/(269.+53.*phase);
            float r=length(gate);
            float mouth=1.-smoothstep(.973,1.006,r);
            float rim=exp(-abs(r-1.011)*76.)+.29*exp(-abs(r-1.076)*68.)+.18*exp(-abs(r-1.132)*109.);
            float sectors=pow(.5+.5*cos(atan(gate.y,gate.x)*55.),8.)*exp(-abs(r-1.096)*87.);
            color=mix(color,sanctum(gate,0.),mouth);
            color+=vec3(1.,.51,.13)*(rim*.4+sectors*.21)*(1.-mouth*.65);
        }
    }else if(phase>=1.){
        float flight=clamp((phase-1.)/.94,0.,1.);
        vec2 p=(uv-vec2(.50,.462))*vec2(2.35294,1.)/(.37+.16*flight);
        float ang=.065*sin(flight*3.4);
        p=mat2(cos(ang),sin(ang),-sin(ang),cos(ang))*p;
        vec3 interior=sanctum(p,phase);
        float strands=pow(.5+.5*cos(atan(p.y,p.x)*51.+1.8*sin(length(p)*11.)),14.);
        interior+=vec3(.78,.35,.11)*strands*exp(-length(p)*1.85)*.15;
        float bloom=exp(-dot(p,p)*2.4)*smoothstep(.58,.96,flight);
        vec3 threshold=vec3(.82,.117,.189);
        color=mix(interior,threshold,smoothstep(.71,1.,flight)*(.47+.53*bloom));
    }
    outc=vec4(color,1.);
}
