#version 430
in vec4 path;
uniform sampler2D plate;
uniform vec4 material;
out vec4 outc;

void main(){
 vec2 uv=path.xy;
 if (material.x==1.) {
  float shadow=exp(-dot((uv-.5)*5.,(uv-.5)*5.))*material.y;
  outc=vec4(.32,.29,.37,shadow);return;
 }
 if(material.x==3.) {
  float ray=pow(max(0.,1.-abs(uv.x*2.-1.)),.35);
  float pulse=exp(-pow((uv.y-fract(material.z+.35))*5.,2.));
  outc=vec4(.26,.69,.91,ray*(.09+.10*pulse)*material.y);return;
 }
 if(material.x==6.) {
  float edge=min(min(uv.x,1.-uv.x),min(uv.y,1.-uv.y));
  vec3 rim=mix(vec3(.32,.42,.52),vec3(.87,.91,.96),smoothstep(.0,.013,edge));
  outc=vec4(rim,material.y*.93);return;
 }
 vec4 image=texture(plate,uv);
 if(material.x==4.){
  vec3 ink=mix(vec3(.08,.29,.43),vec3(.59,.12,.23),clamp(material.z,0.,1.));
  outc=vec4(ink,image.a*material.y);return;
 }
 if(material.x==5.){
  float e=min(min(uv.x,uv.y),min(1.-uv.x,1.-uv.y));
  float outline=smoothstep(.03,.06,e)*(1.-smoothstep(.09,.14,e));
  outc=vec4(mix(vec3(.88,.96,1.),vec3(.31,.59,.72),outline),smoothstep(.0,.05,e)*material.y);return;
 }

 if(material.x==4.) {
   vec3 ink=mix(vec3(.068,.22,.43),vec3(.49,.28,.12),material.w);
   outc=vec4(ink,image.a*material.y);return;
 }
 vec2 edge=min(uv,1.-uv);
 float taper=smoothstep(0.,.024,min(edge.x,edge.y));
 float rim=1.-smoothstep(.002,.014,min(edge.x,edge.y));
 float scan=exp(-pow((uv.x+.34*uv.y-material.z)/.098,2.));
 if(material.x==2.){
  image.rgb*=vec3(.94,.97,1.);
  image.rgb+=vec3(.052,.11,.14)*scan*.32;
  image.a*=taper;
 }else{
  image.rgb*=vec3(1.0,.975,.937);
  image.rgb=mix(image.rgb,vec3(.34,.23,.108),rim*.38);
  image.rgb+=vec3(.096,.059,.014)*scan;
  image.a*=smoothstep(0.,.004,min(edge.x,edge.y));
 }
 outc=vec4(image.rgb,image.a*material.y);
}
