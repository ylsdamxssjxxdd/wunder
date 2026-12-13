#version 430
in vec2 uv;uniform sampler2D img;uniform vec2 res;out vec4 outc;
void main(){vec3 col=vec3(0);for(int i=-1;i<=1;i+=2)for(int j=-1;j<=1;j+=2){col+=texture(img,uv+vec2(i,j)/res).rgb;}outc=vec4(max(vec3(0),(col*.25-.775)*1.56),1.);}
