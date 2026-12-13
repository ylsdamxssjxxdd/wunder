#version 430
in vec2 uv;uniform vec4 u[5];uniform sampler2D img;uniform float T;out vec4 outc;
float fall(vec2 a){return exp(-dot(a,a));}
void main(){vec2 p=uv;int fx=int(u[3].x);float st=u[3].y;float a=u[1].w;
if(fx==1){vec2 s=p*vec2(1408.,768.);
 float h=fall((s-vec2(841.,174.))/vec2(65.,80.));float m=fall((s-vec2(840.,263.))/vec2(95.,100.));
 s+=vec2(1.12*sin(T*1.15),.94*cos(T*1.85))*h;s.y+=m*sin(T*2.11)*1.02;
 float hand=fall((s-vec2(829.,428.))/vec2(47.,49.));s.x+=st*hand*10.;s.y-=st*hand*5.;
 float hair=smoothstep(602.,723.,s.y)+.64*smoothstep(275.,440.,s.y)*smoothstep(874.,1014.,s.x);
 s.y+=sin(T*1.85+s.x*.019)*4.1*hair;s.x+=5.2*hair*cos(s.y*.017-T*1.63);p=s/vec2(1408,768);}
vec4 c=texture(img,p);c.rgb*=u[2].rgb;c.a*=a;
if(fx==1){c.a*=smoothstep(0.,.05,min(min(p.x,1.-p.x),min(p.y,1.-p.y)));c.rgb=mix(c.rgb,vec3(.81,.94,1.),.04);}
if(fx==2){float z=length((p-vec2(st,.50))*vec2(1.,.67));c.rgb=c.rgb*vec3(1.17,1.,.83)*(.46+1.28*exp(-z*5.))+vec3(.25,.18,.05)*exp(-z*11.);}
if(fx==3){c.rgb*=.967+sin(gl_FragCoord.y*2.15)*.033;c.rgb+=.22*exp(-abs(p.x+p.y*.24-st)*23.);}
if(fx==4)c.a*=1.-smoothstep(st,st+.005,uv.x);
if(fx==6){float l=dot(c.rgb,vec3(.21,.68,.11));c.rgb=mix(c.rgb,vec3(.06,.19,.27)+l*vec3(.57,.76,.82),.47);c.rgb+=vec3(.25,.65,.99)*exp(-abs(uv.x-st)*48.);}
if(fx==7 || fx==8){
    vec2 margin=min(uv,1.-uv);
    float feather=smoothstep(0.,.071,margin.x)*smoothstep(0.,.092,margin.y);
    float highlight=exp(-pow((uv.x+0.24*uv.y-st)*9.4,2.));
    if(fx==7){
        vec3 light=mix(vec3(.45,.56,.81),vec3(.87,.28,.15),clamp(uv.x+.16*uv.y,0.,1.));
        c.rgb=mix(c.rgb,c.rgb*.91+light*.14,highlight*.56);
    } else {
        c.rgb*=.967+sin(gl_FragCoord.y*2.15)*.018;
        c.rgb+=vec3(.24,.075,.094)*highlight*.37;
    }
    c.a*=feather;
}
outc=c;}
