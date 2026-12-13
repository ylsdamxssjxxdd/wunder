#version 430
uniform vec2 viewSize;
layout(location=0)in vec3 v;layout(location=1)in vec3 vn;layout(location=2)in vec3 col;layout(location=3)in vec3 spec;
uniform vec4 c[6];uniform mat4 bone[32];uniform int flatmap;out vec3 p,n,A,obj,localNormal,shipForward;out float occ,emit;flat out int joint;
void main(){joint=int(spec.y+.5);mat4 m=bone[joint];vec3 local=v;
if(int(c[4].w)==5){
 float fraction=max(0.,1.-smoothstep(.67,1.55,v.y));
 float pump=c[4].x*fraction;
 float twist=.095*pump*(1.-smoothstep(-1.40,.67,v.y));
 local.xz=mat2(cos(twist),sin(twist),-sin(twist),cos(twist))*v.xz*(1.-.121*pump);
 local.y=.41+(v.y-.41)*(1.-.059*pump);
}
p=(m*vec4(local,1.)).xyz;obj=v;localNormal=vn;shipForward=mat3(m)*vec3(1.,0.,0.);n=mat3(m)*vn;A=col;occ=spec.z;emit=spec.x;
vec3 d=p-c[0].xyz;float z=dot(c[3].xyz,d);gl_Position=vec4(dot(c[1].xyz,d)*c[0].w/(viewSize.x*.5),dot(c[2].xyz,d)*c[0].w/(viewSize.y*.5),z*1.000001-c[5].z,z);if(flatmap==1)gl_Position=vec4((p.xz-c[5].xy)/156.,0,1);}
