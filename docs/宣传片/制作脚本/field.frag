#version 430
in vec4 path;
out vec4 outc;
float hexDistance(vec2 p) {
    p=abs(p);
    return max(p.x*.8660254+p.y*.5,p.y);
}
float lattice(vec2 p) {
    vec2 spacing=vec2(1.73205,1.);
    vec2 a=mod(p,spacing)-spacing*.5;
    vec2 b=mod(p-spacing*.5,spacing)-spacing*.5;
    return .5-hexDistance(dot(a,a)<dot(b,b)?a:b);
}
void main() {
    vec2 p=path.xy;
    float dist=hexDistance(p);
    float w=max(.0012,fwidth(dist));
    float face=1.-smoothstep(1.-w,1.+w,dist);
    if(face<.001) discard;
    float edge=1.-smoothstep(.0009,.003+w*.72,abs(1.-dist));
    float fine=1.-smoothstep(.0007,.0019+w*.72,abs(.951-dist));
    float phosphor=exp(-abs(.995-dist)*52.);
    float fracture=max(0.,-path.w);
    float wave=(dist-abs(path.w))*14.;
    float pulse=exp(-wave*wave);
    float zig=.027*sin(p.y*37.)+.036*sin(p.y*13.);
    float crackWidth=max(.0024,fwidth(p.x));
    float mainCrack=1.-smoothstep(.005,.006+crackWidth,abs(p.x+zig-.19*p.y));
    float forkUpper=1.-smoothstep(.003,.004+crackWidth,abs(p.x+zig*.77+.62*(p.y-.16)));
    float forkLower=1.-smoothstep(.002,.004+crackWidth,abs(p.x-zig*.81-.57*(p.y+.09)));
    float branches=max(forkUpper*smoothstep(.11,.20,p.y),forkLower*(1.-smoothstep(-.44,-.14,p.y)));
    float spread=(1.-smoothstep(fracture*2.14-.16,fracture*2.14+.008,abs(p.y)))*smoothstep(.025,.14,fracture);
    float crack=(mainCrack+.63*branches)*spread;
    float cell=lattice(p*7.8);
    float mesh=1.-smoothstep(.009,.016+.7*fwidth(cell),abs(cell));
    float braced=mesh*(.18+.57*pulse);
    float scan=pulse*(.12+.18*mesh);
    float interior=.034+.235*braced+scan+.047*phosphor;
    float trace=edge*.9+fine*.45+phosphor*.13;
    vec3 tint=mix(vec3(.90,.604,.019),vec3(1.0,.82,.24),clamp(trace*.75+pulse*.31+mesh*.16,0.,1.));
    tint=mix(tint,vec3(.91,.50,.047),clamp(crack*.75,0.,1.));
    float opacity=path.z*face*min(.96, trace+interior+crack*.65);
    outc=vec4(tint,opacity);
}
