#version 430
layout(location=4) in vec4 p;layout(location=5) in vec4 col;out vec4 cc;uniform vec2 res;
void main(){cc=col;gl_Position=vec4(p.xy/vec2(960.,408.)-1.,0.,1.);gl_PointSize=p.z*res.x/1920.;}
