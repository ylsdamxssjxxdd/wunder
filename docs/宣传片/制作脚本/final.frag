#version 430
in vec2 uv;uniform vec4 ef[2];uniform sampler2D img,bloom,depth;uniform float T;uniform vec2 res;out vec4 outc;
float hash(vec2 s){vec3 a=fract(s.xyx*.1031);a+=dot(a,a.yzx+33.33);return fract((a.x+a.y)*a.z);}
void main(){vec2 q=uv-.5,p=uv,dx=1./res;float k=ef[1].x;float r=dot(q,q);
if(k>0.)p.x+=k*(hash(vec2(floor(p.y*72.),T))-.5)*.06*step(.77,hash(vec2(floor(p.y*18.),T)));
vec3 C=texture(img,p).rgb;
if(ef[0].w>0.){vec4 dep=textureGather(depth,p);float md=max(max(dep.x,dep.y),max(dep.z,dep.w));float mn=min(min(dep.x,dep.y),min(dep.z,dep.w));C*=1.-.58*smoothstep(.021,.13,(md-mn)/(.00014+1.-mn));
vec3 b=texture(img,p+vec2(.65,.65)*dx).rgb+texture(img,p-vec2(.65,.65)*dx).rgb+texture(img,p+vec2(-.65,.65)*dx).rgb+texture(img,p+vec2(.65,-.65)*dx).rgb;C=C*.76+b*.06;}
vec2 dis=q*(ef[1].y+k*20.)*dx;C.r=mix(C.r,texture(img,p+dis).r,.48);C.b=mix(C.b,texture(img,p-dis).b,.48);
vec3 B=texture(bloom,p).rgb;for(int i=0;i<4;i++){float an=1.571*i+.43;vec2 dir=vec2(cos(an),sin(an));B+=texture(bloom,p+dir*dx*10.).rgb+texture(bloom,p+dir*dx*23.).rgb*.55;}

vec3 streak=vec3(0.);for(int j=0;j<6;j++){float w=12.+float(j*j)*4.8;streak+=texture(bloom,p+dx*vec2(w,0)).rgb+texture(bloom,p-dx*vec2(w,0)).rgb;}
C+=ef[0].x*(B*.29+.035*streak)*max(vec3(.11),1.4-C);C=max(C,vec3(.0));C=min(C,vec3(.86))+.14*(1.-exp(-max(C-.86,0.)*7.14));
vec3 grade=vec3(.008,.015,.034);C=grade+(1.-grade)*C;
C=(C-.45)*1.054+.448;C*=1.020;C*=1.-r*ef[0].y;C+=ef[0].z;C=mix(C,vec3(1.,.046,.013),ef[1].z);C+=(hash(gl_FragCoord.xy)-.5)*.007;outc=vec4(C*ef[1].w,1.);}
