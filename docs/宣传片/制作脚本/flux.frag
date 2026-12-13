#version 430
in vec4 path;out vec4 outc;uniform float T;
void main(){float age=clamp(path.x,0.,1.);float y=abs(path.y),nt=path.w;
float beam=exp(-19.*y*y);float soft=exp(-3.9*y*y);float flare=exp(-24.*age-6.*y);
float fade=exp(-age*1.37)*(1.-smoothstep(.49,1.,age));
float flow=.97+.03*sin(age*65.-T*5.1+sin(age*41.));
vec3 cold=mix(vec3(.015,.31,.89),vec3(.036,.83,1.32),exp(-3.6*y-age*4.2));
vec3 hot=mix(vec3(1.,.112,.018),vec3(1.46,.74,.19),exp(-4.2*y-2.6*age));
vec3 color=mix(cold,hot,nt)+flare*vec3(1.25,1.46,1.58);
float alpha=path.z*fade*flow*min(1.,.946*beam+.29*soft)*(1.-smoothstep(.79,1.,y));outc=vec4(color,alpha);}
