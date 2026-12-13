#version 430
in vec4 path;
out vec4 outc;
void main(){
    float hex=max(abs(path.x),dot(abs(path.xy),vec2(.5,.8660254)));
    float side=smoothstep(.006,.36,fwidth(path.z)*1.7);
    float edge=smoothstep(.955-max(fwidth(hex),.008),1.0,hex);
    vec3 face=mix(vec3(.82,.90,.95),vec3(.97,.994,1.),clamp(path.z*2.1,0.,1.));
    face=mix(face,vec3(.41,.58,.68),edge*.76);
    face=mix(face,vec3(.47,.65,.76),side*.91);
    outc=vec4(face,path.w);
}
