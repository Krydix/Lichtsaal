#include <stdio.h>
#include <stdlib.h>
#include <math.h>
#define FS 48000
#define D (FS*12)
#define T 6.28318530718
static double a[D],b[D];
double randf(){return rand()/(double)RAND_MAX*2-1;}
void knock(double t,double amp,double pitch,double dur){
 double v=0;
 for(int i=0;i<FS*dur*6;i++){
 int k=round(t*FS)+i;if(k>=D)break;
 double s=i/(double)FS;
 v+=.31*(randf()-v);
 a[k]+=amp*(.58*v+.21*sin(T*pitch*s)+.18*sin(T*pitch*s*2.319)+.06*sin(T*pitch*s*4.44))*exp(-s/dur);
 }
}
int main(){
 knock(.036,.83,290,.014);knock(.072,.53,188,.018);knock(.145,.21,707,.007);
 double p=0,air=0,v=0,m=0,next=0;
 for(int i=0;i<D;i++){
 double t=i/(double)FS;
 double r=fmin(1,fmax(0,(t-.07)*2.65));
 p+=24*r/FS*(1+.002*sin(T*1.1*t));
 if(p>next){next++;double w=(.18+.04*randf())*(1+.1*sin(T*1.7*t))*(.84+.5*exp(-2*t));
 knock(t,w,530+randf()*31,.0034);knock(t+.007+.0006*randf(),w*.72,1530,.0017);knock(t+.0205,w*.81,305,.0043);
 if((int)next%12==0)knock(t+.029,.062,172,.009);
 }
 v+=.08*(randf()-v);air+=.007*(v-air);m+=.0015*(air-m);
 a[i]+=(.06*v+.14*air+.61*m)*(.22+.78*r)+r*(.013*sin(T*p*4)+.022*sin(T*p*2)+.007*sin(T*p*8)+.004*sin(T*50*t));
 }
 knock(2.42,.285,385,.010);knock(2.454,.194,704,.009);
 for(int j=0;j<90;j++){int d=(.019+(randf()+1)*.21)*FS;double g=.14*exp(-d/(.147*FS))*randf();for(int k=d;k<D;k++)b[k]+=g*a[k-d];}
 double peak=0;for(int i=0;i<D;i++){a[i]=(a[i]+b[i])*fmin(1,(D-i)/48000.);peak=fmax(peak,fabs(a[i]));}
 for(int i=0;i<D;i++){float y=.49*a[i]/peak;fwrite(&y,4,1,stdout);}
}
