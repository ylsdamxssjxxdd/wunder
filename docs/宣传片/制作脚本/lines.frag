#version 430
in vec4 cc;out vec4 outc;uniform int point;
void main(){outc=cc;if(point==1){float r=length(gl_PointCoord-.5)*2.;outc.a*=max(0.,1.-r*r)*(.63*exp(-r*5.)+.37*exp(-r*r*47.));}}
