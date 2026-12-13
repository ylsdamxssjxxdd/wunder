#version 430
uniform vec2 viewSize;
layout(location=4)in vec4 pos;layout(location=5)in vec4 params;
out vec4 path;uniform vec4 c[4];
void main(){vec3 d=pos.xyz-c[0].xyz;float z=dot(c[3].xyz,d);gl_Position=vec4(dot(c[1].xyz,d)*c[0].w/(viewSize.x*.5),dot(c[2].xyz,d)*c[0].w/(viewSize.y*.5),z*1.000001-.16,z);path=params;}
