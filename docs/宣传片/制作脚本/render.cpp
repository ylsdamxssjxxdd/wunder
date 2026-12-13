#define GL_GLEXT_PROTOTYPES 1
#include <EGL/egl.h>
#include <GL/gl.h>
#include <GL/glext.h>
#include <cstdio>
#include <vector>
#include <cstring>
#include <cmath>
#include <fstream>
#include <string>
#include <cstdlib>
using namespace std;
int W,H;GLuint prog[14],scene,output,depth,img,shadow,shadfbo,blur,blurfbo,lineV,cur;float sec;
GLuint shader(GLenum typ,string fn){ifstream f(fn);string s((istreambuf_iterator<char>(f)),{}); if(s.empty())abort(); auto x=glCreateShader(typ);auto b=s.c_str();glShaderSource(x,1,&b,0);glCompileShader(x);int ok;glGetShaderiv(x,GL_COMPILE_STATUS,&ok); if(!ok){char t[6000];glGetShaderInfoLog(x,6000,0,t);fprintf(stderr,"%s: %s\n",fn.c_str(),t);exit(1);}return x;}
void load(int i,string v,string f){auto p=glCreateProgram();glAttachShader(p,shader(GL_VERTEX_SHADER,v+".vert"));glAttachShader(p,shader(GL_FRAGMENT_SHADER,f+".frag"));glLinkProgram(p);int ok;glGetProgramiv(p,GL_LINK_STATUS,&ok);if(!ok){char t[5000];glGetProgramInfoLog(p,5000,0,t);fprintf(stderr,"link: %s\n",t);exit(1);}prog[i]=p;}
GLuint tex(int w,int h,int kind=GL_RGBA8,int format=GL_RGBA,void *ptr=nullptr,bool mip=false){GLuint t;glGenTextures(1,&t);glBindTexture(GL_TEXTURE_2D,t);glTexImage2D(GL_TEXTURE_2D,0,kind,w,h,0,format,kind==GL_DEPTH_COMPONENT24?GL_FLOAT:GL_UNSIGNED_BYTE,ptr);glTexParameteri(GL_TEXTURE_2D,GL_TEXTURE_WRAP_S,GL_CLAMP_TO_EDGE);glTexParameteri(GL_TEXTURE_2D,GL_TEXTURE_WRAP_T,GL_CLAMP_TO_EDGE);glTexParameteri(GL_TEXTURE_2D,GL_TEXTURE_MAG_FILTER,GL_LINEAR);glTexParameteri(GL_TEXTURE_2D,GL_TEXTURE_MIN_FILTER,mip?GL_LINEAR_MIPMAP_LINEAR:GL_LINEAR);if(mip)glGenerateMipmap(GL_TEXTURE_2D);return t;}
GLuint fbo(GLuint t,GLuint z=0){GLuint p;glGenFramebuffers(1,&p);glBindFramebuffer(GL_FRAMEBUFFER,p);glFramebufferTexture2D(GL_FRAMEBUFFER,GL_COLOR_ATTACHMENT0,GL_TEXTURE_2D,t,0);if(z)glFramebufferTexture2D(GL_FRAMEBUFFER,GL_DEPTH_ATTACHMENT,GL_TEXTURE_2D,z,0);if(glCheckFramebufferStatus(GL_FRAMEBUFFER)!=GL_FRAMEBUFFER_COMPLETE)abort();return p;}
GLuint U(const char*name){return glGetUniformLocation(cur,name);} void bind(int i,GLuint t,const char*n){glActiveTexture(GL_TEXTURE0+i);glBindTexture(GL_TEXTURE_2D,t);glUniform1i(U(n),i);glActiveTexture(GL_TEXTURE0);}
void use(int i){cur=prog[i];glUseProgram(cur);glUniform1f(U("T"),sec);glUniform2f(U("res"),W,H);glUniform2f(U("viewSize"),816.f*W/H,816.f);}
void send(const char*n,float *a,int cnt=1){glUniform4fv(U(n),cnt,a);}void quad(){glDrawArrays(GL_TRIANGLE_STRIP,0,4);}
void blend(int k=0){if(!k)glDisable(GL_BLEND);else{glEnable(GL_BLEND);glBlendFunc(GL_SRC_ALPHA,k==1?GL_ONE_MINUS_SRC_ALPHA:GL_ONE);}}
GLuint va[24];int cnt[24];
void mesh(int i){glBindVertexArray(va[i]);glDrawElements(GL_TRIANGLES,cnt[i],GL_UNSIGNED_INT,0);glBindVertexArray(0);}
extern "C"{
void init(int w,int h){W=w;H=h;auto ed=eglGetDisplay(EGL_DEFAULT_DISPLAY);int a,b;if(!eglInitialize(ed,&a,&b))abort();eglBindAPI(EGL_OPENGL_API); EGLConfig cfg;int ca[]={EGL_SURFACE_TYPE,EGL_PBUFFER_BIT,EGL_RENDERABLE_TYPE,EGL_OPENGL_BIT,EGL_NONE}; eglChooseConfig(ed,ca,&cfg,1,&a);auto ctx=eglCreateContext(ed,cfg,0,0);if(!eglMakeCurrent(ed,0,0,ctx))abort();
 load(0,"full","land");load(1,"ship","ship");load(2,"sprite","sprite");load(3,"full","final");load(4,"full","blur");load(5,"full","graphic");load(6,"lines","lines");load(7,"flux","flux");load(8,"flux","field");load(9,"flux","plate");load(10,"flux","lifted_cells");
 glGenBuffers(1,&lineV);glEnable(GL_PROGRAM_POINT_SIZE);
 shadow=tex(2048,2048);shadfbo=fbo(shadow);glBindTexture(GL_TEXTURE_2D,shadow);glTexParameteri(GL_TEXTURE_2D,GL_TEXTURE_MIN_FILTER,GL_LINEAR_MIPMAP_LINEAR);
 depth=tex(w,h,GL_DEPTH_COMPONENT24,GL_DEPTH_COMPONENT);img=tex(w,h,GL_RGBA16F);scene=fbo(img,depth);output=fbo(tex(w,h));blur=tex(w/4,h/4,GL_RGBA16F);blurfbo=fbo(blur);glPixelStorei(GL_PACK_ALIGNMENT,1);glPixelStorei(GL_UNPACK_ALIGNMENT,1);
}
int texture(int w,int h,void *p){return tex(w,h,GL_RGBA8,GL_RGBA,p,true);}void release(GLuint k){glDeleteTextures(1,&k);}
void start(float t,float r,float g,float b){sec=t;glViewport(0,0,W,H);blend();glDisable(GL_DEPTH_TEST);glBindFramebuffer(GL_FRAMEBUFFER,scene);glClearColor(r,g,b,1.);glClear(GL_COLOR_BUFFER_BIT|GL_DEPTH_BUFFER_BIT);}

void loadmesh(int k,int n,int m,float *v,unsigned *idx){cnt[k]=m;GLuint b[2];glGenVertexArrays(1,&va[k]);glBindVertexArray(va[k]);glGenBuffers(2,b);glBindBuffer(GL_ARRAY_BUFFER,b[0]);glBufferData(GL_ARRAY_BUFFER,n*48,v,GL_STATIC_DRAW);glBindBuffer(GL_ELEMENT_ARRAY_BUFFER,b[1]);glBufferData(GL_ELEMENT_ARRAY_BUFFER,m*4,idx,GL_STATIC_DRAW);for(int j=0;j<4;j++){glEnableVertexAttribArray(j);glVertexAttribPointer(j,3,GL_FLOAT,GL_FALSE,48,(void*)(long)(j*12));}glBindVertexArray(0);}
static float launchParams[4], bayParams[4];
void set_bay(const float* params){memcpy(bayParams,params,sizeof(bayParams));}
void set_launch(const float* params){memcpy(launchParams,params,sizeof(launchParams));}
void draw(int k,float*c,float*j,int how){blend();
 if(how==1){glBindFramebuffer(GL_FRAMEBUFFER,shadfbo);glViewport(0,0,2048,2048);glClearColor(0,0,0,1);glClear(GL_COLOR_BUFFER_BIT);use(1);send("c",c,6);glUniformMatrix4fv(U("bone"),32,GL_TRUE,j);glUniform1i(U("flatmap"),1);mesh(k);glUniform1i(U("flatmap"),0);glBindTexture(GL_TEXTURE_2D,shadow);glGenerateMipmap(GL_TEXTURE_2D);
 glBindFramebuffer(GL_FRAMEBUFFER,scene);glViewport(0,0,W,H);}
 if(how==1||how==2){use(0);bind(0,shadow,"mask");send("c",c,6);send("launch",launchParams);send("bay",bayParams);
 quad();}
 if(k>=0){use(1);send("c",c,6);send("bay",bayParams);glUniformMatrix4fv(U("bone"),32,GL_TRUE,j);glEnable(GL_DEPTH_TEST);mesh(k);glDisable(GL_DEPTH_TEST);}}
void sprite(int k,float *m,int mode){blend(mode);use(2);send("u",m,5);bind(0,k,"img");quad();}
void graph(float *m,int mode){blend(mode);use(5);send("f",m,4);quad();}
void lines(int n,void *p,int mode,int points){blend(mode);use(6);glBindBuffer(GL_ARRAY_BUFFER,lineV);glBufferData(GL_ARRAY_BUFFER,n*32,p,GL_STREAM_DRAW);glEnableVertexAttribArray(4);glVertexAttribPointer(4,4,GL_FLOAT,GL_FALSE,32,0);glEnableVertexAttribArray(5);glVertexAttribPointer(5,4,GL_FLOAT,GL_FALSE,32,(void*)16);glUniform1i(U("point"),points);glDrawArrays(points==2?GL_TRIANGLES:points==1?GL_POINTS:GL_LINES,0,n);glDisableVertexAttribArray(4);glDisableVertexAttribArray(5);}
void stream(int n,void* p,float* cam){blend(1);use(7);glEnable(GL_DEPTH_TEST);glDepthMask(GL_FALSE);send("c",cam,4);glBindBuffer(GL_ARRAY_BUFFER,lineV);glBufferData(GL_ARRAY_BUFFER,n*32,p,GL_STREAM_DRAW);for(int j=4;j<6;j++){glEnableVertexAttribArray(j);glVertexAttribPointer(j,4,GL_FLOAT,GL_FALSE,32,(void*)(long)((j-4)*16));}glDrawArrays(GL_TRIANGLES,0,n);glDisableVertexAttribArray(4);glDisableVertexAttribArray(5);glDepthMask(GL_TRUE);glDisable(GL_DEPTH_TEST);}
void field_mesh(int n,void* p,float* cam){blend(1);use(8);glEnable(GL_DEPTH_TEST);glDepthMask(GL_FALSE);send("c",cam,4);glBindBuffer(GL_ARRAY_BUFFER,lineV);glBufferData(GL_ARRAY_BUFFER,n*32,p,GL_STREAM_DRAW);for(int j=4;j<6;j++){glEnableVertexAttribArray(j);glVertexAttribPointer(j,4,GL_FLOAT,GL_FALSE,32,(void*)(long)((j-4)*16));}glDrawArrays(GL_TRIANGLES,0,n);glDisableVertexAttribArray(4);glDisableVertexAttribArray(5);glDepthMask(GL_TRUE);glDisable(GL_DEPTH_TEST);}
void lifted_cells(int n,void* p,float* cam){blend(1);use(10);glEnable(GL_DEPTH_TEST);glDepthMask(GL_FALSE);send("c",cam,4);glBindBuffer(GL_ARRAY_BUFFER,lineV);glBufferData(GL_ARRAY_BUFFER,n*32,p,GL_STREAM_DRAW);for(int j=4;j<6;j++){glEnableVertexAttribArray(j);glVertexAttribPointer(j,4,GL_FLOAT,GL_FALSE,32,(void*)(long)((j-4)*16));}glDrawArrays(GL_TRIANGLES,0,n);glDisableVertexAttribArray(4);glDisableVertexAttribArray(5);glDepthMask(GL_TRUE);glDisable(GL_DEPTH_TEST);}
void world_plate(GLuint textureId, void* vertices, float* camera, float* options){
 blend(1);use(9);bind(0,textureId,"plate");
 glEnable(GL_DEPTH_TEST);glDepthMask(GL_FALSE);
 send("c",camera,4);send("material",options);
 glBindBuffer(GL_ARRAY_BUFFER,lineV);glBufferData(GL_ARRAY_BUFFER,6*32,vertices,GL_STREAM_DRAW);
 for(int index=4;index<6;index++){
  glEnableVertexAttribArray(index);
  glVertexAttribPointer(index,4,GL_FLOAT,GL_FALSE,32,(void*)(long)((index-4)*16));
 }
 glDrawArrays(GL_TRIANGLES,0,6);
 glDisableVertexAttribArray(4);glDisableVertexAttribArray(5);
 glDepthMask(GL_TRUE);glDisable(GL_DEPTH_TEST);
}
void finish(void*out,float*effects){blend();glBindFramebuffer(GL_FRAMEBUFFER,blurfbo);glViewport(0,0,W/4,H/4);use(4);bind(0,img,"img");quad();glBindFramebuffer(GL_FRAMEBUFFER,output);glViewport(0,0,W,H);use(3);send("ef",effects,2);bind(0,img,"img");bind(1,blur,"bloom");bind(2,depth,"depth");quad();glReadPixels(0,0,W,H,GL_RGBA,GL_UNSIGNED_BYTE,out);}
}
