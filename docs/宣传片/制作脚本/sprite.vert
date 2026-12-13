#version 430
out vec2 uv; uniform vec4 u[5];
void main(){uv=vec2(gl_VertexID%2,gl_VertexID/2);vec2 q=uv-.5;vec2 p=q*u[0].zw;float a=u[1].x;float z=1.+dot(q,u[1].yz);p=mat2(cos(a),sin(a),-sin(a),cos(a))*p;gl_Position=vec4((u[0].xy/vec2(960,408)-1.)*z+p/vec2(960,408),0,z);}
