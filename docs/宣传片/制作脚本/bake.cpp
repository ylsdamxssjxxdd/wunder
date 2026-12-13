#include<algorithm>
#include<vector>
#include<cstdio>
#include<cmath>
#include<omp.h>
using namespace std;
struct Point{float x,y,z;}; struct vert{Point p,n;float id;};
const int N=269480,M=312598,S=2560,K=88;
int tri[M][3];vert v[N];float occ[K][N],ao[N];
int main(){auto f=fopen("verts","rb");auto n=fread(v,sizeof(vert),N,f);fclose(f);f=fopen("inds","rb");fread(tri,12,M,f);fclose(f);
#pragma omp parallel for num_threads(12)
for(int k=0;k<K;k++){
vector<float>d(S*S,-500);vector<Point>P(n);float a=k*2.3999632f,h=(k+.5f)/K*2-1,r=sqrt(1-h*h),c=cos(a),s=sin(a),t=(S-1)/224.f;
for(int j=0;j<n;j++){auto p=v[j].p;float e=p.x*c+p.z*s;P[j]={S/2+(p.x*s-p.z*c)*t,S/2+(p.y*r-e*h)*t,e*r+p.y*h};}
for(auto& T:tri){auto A=P[T[0]],B=P[T[1]],C=P[T[2]];int x0=ceil(min({A.x,B.x,C.x})),x1=max({A.x,B.x,C.x}),y0=ceil(min({A.y,B.y,C.y})),y1=max({A.y,B.y,C.y});float u=B.x-A.x,w=B.y-A.y,b=C.x-A.x,l=C.y-A.y,det=u*l-w*b;if(abs(det)<.00001)continue;
for(int y=y0;y<=y1;y++) for(int x=x0;x<=x1;x++){float m=((x-A.x)*l-(y-A.y)*b)/det,o=((y-A.y)*u-(x-A.x)*w)/det;if(m>=0&&o>=0&&m+o<=1){float &z=d[y*S+x];z=max(z,A.z+(B.z-A.z)*m+(C.z-A.z)*o);}}}
for(int i=0;i<n;i++){auto p=P[i],q=v[i].n;float l=max(0.f,(q.x*c+q.z*s)*r+q.y*h);float dz=d[int(p.y+.5)*S+int(p.x+.5)]-p.z;occ[k][i]=l*(dz>.14?(dz>12?.75:.96):0.f);}}
for(int i=0;i<n;i++){float o=0;for(int k=0;k<K;k++)o+=occ[k][i];ao[i]=1-min(.96f,o*4/K);}f=fopen("ao","wb");fwrite(ao,4,n,f);fclose(f);printf("ambient baked for %ld vertices\n",n);}
