#import <Cocoa/Cocoa.h>
#import <CoreImage/CoreImage.h>
#include <math.h>
#define W 1672
#define H 940
#define N (W*H)
#define PI M_PI
#define TAU (2*PI)
static uint8_t plate[N],dark[N],buf[N],flare[N],beam[N];
static CGContextRef c;
uint32_t seed=855;
static inline uint32_t rng(){seed^=seed<<13;seed^=seed>>17;seed^=seed<<5;return seed;}
static inline double rnd(){return rng()*(1./4294967296.);}
static inline double sat(double x){return fmax(0,fmin(1,x));}
static inline double smooth(double x){x=sat(x);return x*x*(3-2*x);}
void paint(double v,double a){CGContextSetGrayFillColor(c,v,a);CGContextSetGrayStrokeColor(c,v,a);}
void line(double x,double y,double X,double Y,double w){CGContextSetLineWidth(c,w);CGContextMoveToPoint(c,x,y);CGContextAddLineToPoint(c,X,Y);CGContextStrokePath(c);}
void dot(double x,double y,double r){CGContextFillEllipseInRect(c,CGRectMake(x-r,y-r,2*r,2*r));}
void ring(double x,double y,double r,double w){CGContextSetLineWidth(c,w);CGContextStrokeEllipseInRect(c,CGRectMake(x-r,y-r,2*r,2*r));}
void title(NSString *s,NSString *fn,double size,double x,double y,double kern){
 CTFontRef font=CTFontCreateWithName((__bridge CFStringRef)fn,size,NULL);
 NSAttributedString* a=[[NSAttributedString alloc]initWithString:s attributes:@{(__bridge NSString*)kCTFontAttributeName:(__bridge id)font,(__bridge NSString*)kCTKernAttributeName:@(kern),(__bridge NSString*)kCTForegroundColorFromContextAttributeName:@YES}];
 CTLineRef t=CTLineCreateWithAttributedString((__bridge CFAttributedStringRef)a);
 CGRect box=CTLineGetBoundsWithOptions(t,kCTLineBoundsUseGlyphPathBounds);
 CGContextSaveGState(c); CGContextTranslateCTM(c,x-CGRectGetMidX(box),y+CGRectGetMidY(box));CGContextScaleCTM(c,1,-1);
 CGContextSetTextMatrix(c,CGAffineTransformIdentity);CGContextSetTextPosition(c,0,0);CTLineDraw(t,c);
 CGContextRestoreGState(c);CFRelease(t);CFRelease(font);
}
void reel(double x,double y,double radius,double spool,double a){
 CGContextSaveGState(c);CGContextTranslateCTM(c,x,y);CGContextScaleCTM(c,radius/125*.96,radius/125);
 CGContextRotateCTM(c,a);
 paint(.07,1);dot(0,0,spool);paint(.205,.84);
 for(double r=28;r<spool-1;r+=2.6)ring(0,0,r,.76);
 paint(.049,1);ring(0,0,118.5,13);dot(0,0,35);
 for(int j=0;j<6;j++){
 CGContextRotateCTM(c,PI/3);
 CGContextMoveToPoint(c,-31,17);
 CGContextAddCurveToPoint(c,-8,39,-13,70,-12,94);
 CGContextAddQuadCurveToPoint(c,-12,113,-32,111);CGContextAddLineToPoint(c,-31,116);
 CGContextAddLineToPoint(c,31,116);CGContextAddLineToPoint(c,32,111);
 CGContextAddQuadCurveToPoint(c,12,113,12,94);CGContextAddCurveToPoint(c,13,70,8,39,31,17);CGContextClosePath(c);CGContextFillPath(c);
 paint(.18,1);dot(0,118,2.1);paint(.05,1);dot(0,119,1.5);
 paint(.22,1);dot(0,25,2.6);paint(.05,1);dot(0,26,2.3);
 }
 paint(.16,1);ring(0,0,122,.8);ring(0,0,18,1.3);paint(.35,1);ring(0,0,8,1.8);paint(.8,1);dot(0,0,3.8);
 CGContextRestoreGState(c);
}
void feed(double x,double y,double R,double X,double Y,double travel,int plates){
 // Tangent in the plane of the reel. The last part wraps underneath the flange.
 double rx=.96*R,ry=R,u=(X-x)/rx,v=(Y-y)/ry;
 double phi=atan2(v,u)+acos(1/hypot(u,v));
 double a=x+rx*cos(phi),b=y+ry*sin(phi),len=hypot(X-a,Y-b);
 CGContextSaveGState(c); CGContextSetLineCap(c,kCGLineCapRound);
 CGContextMoveToPoint(c,X,Y);CGContextAddLineToPoint(c,a,b);
 for(int j=1;j<=60;j++){
   double t=j/60.,r=1-.23*t*t;
   CGContextAddLineToPoint(c,x+rx*r*cos(phi+t),y+ry*r*sin(phi+t));
 }
 paint(.042,1);CGContextSetLineWidth(c,plates?7.4:6.1);CGContextStrokePath(c);
 CGContextTranslateCTM(c,a,b);CGContextRotateCTM(c,atan2(a-X,Y-b));
 // Perforations follow the film and stop underneath the rim of the guide.
 // The live screen moves these on a separate layer behind the reel spokes.
 if(!plates)for(double s=travel-floor(travel/7.8)*7.8;s<len-5;s+=7.8){
    paint(.52,.9*smooth(s/9));CGContextFillRect(c,CGRectMake(-1,s,2,2.7));
 }
 CGContextRestoreGState(c);
 paint(.04,1);dot(X,Y,7);paint(.17,1);ring(X,Y,5,1.2);dot(X,Y,1.6);
}

int side; char cells[4096];
void leader(int f){
 CGContextSaveGState(c);
 CGContextClipToRect(c,CGRectMake(813,98,753,653));
 CGContextTranslateCTM(c,1190+rnd()*3,427+rnd()*5);
 int count=3-f/16;
 double end=TAU*(f%16+.6)/16-PI/2;
 paint(0,.23);CGContextMoveToPoint(c,0,0);CGContextAddArc(c,0,0,600,-PI/2,end,0);CGContextClosePath(c);CGContextFillPath(c);
 paint(0,.65);line(0,0,600*cos(end),600*sin(end),3);line(-390,0,390,0,2);line(0,-340,0,340,2);
 for(int i=0;i<60;i++){double a=i*PI/30;double r=i%5?234:243;line(227*cos(a),227*sin(a),r*cos(a),r*sin(a),i%5?1:3);}
 paint(.12,.85);ring(0,0,219,3);ring(0,0,204,2);
 paint(.02,.99);title([NSString stringWithFormat:@"%d",count],@"HelveticaNeue-Bold",360,0,0,0);
 title(@"L I C H T S A A L",@"Futura-Medium",21,0,-279,3);
 title(@"35 MM     /     24  FPS",@"Menlo-Bold",18,0,279,2);
 CGContextRestoreGState(c);
}
void card(){
 paint(.027,1);title(@"Lichtsaal",@"BodoniSvtyTwoITCTT-Bold",145,1190,207,-5);
 int scale=round(300./side); paint(.021,1); for(int j=0;j<side;j++)for(int i=0;i<side;i++)if(cells[j*side+i]==49)CGContextFillRect(c,CGRectMake(1190+(i-side/2.)*scale,460+(j-side/2.)*scale,scale,scale));
 paint(.035,1);title(@"Scan to join",@"Futura-Medium",40,1190,673,.5);
}
static double phase(double t){return t<.5?t*t:t-.25;}
int main(int argc,char **argv){@autoreleasepool{
 if(argc<3)return 1;
 int plates=argc>3 && !strcmp(argv[3],"--plates");
 if(!plates){
    FILE *fp=fopen("demo-qr.txt","r"); if(!fp || fscanf(fp,"%d %4095s",&side,cells)!=2)return 2; fclose(fp);
 }
 CGColorSpaceRef g=CGColorSpaceCreateDeviceGray();
 c=CGBitmapContextCreate(buf,W,H,8,W,g,(CGBitmapInfo)kCGImageAlphaNone);
 NSImage *img=[[NSImage alloc]initWithContentsOfFile:@(argv[1])];if(!img)return 1;
 NSImage *room=[[NSImage alloc]initWithContentsOfFile:@(argv[2])];if(!room)return 1;
 CGContextDrawImage(c,CGRectMake(0,0,W,H),[room CGImageForProposedRect:NULL context:nil hints:nil]);memcpy(dark,buf,N);
 CGContextDrawImage(c,CGRectMake(0,0,W,H),[img CGImageForProposedRect:NULL context:nil hints:nil]);
 memcpy(plate,buf,N);CGContextTranslateCTM(c,0,H);CGContextScaleCTM(c,1,-1);
 for(int y=0;y<H;y++)for(int x=0;x<W;x++){
 int k=y*W+x;
 double u=x-467,v=y-515+.23*u;
 double cone=smooth((x-460.)/8)*smooth((941.-x)/174)*smooth((.68*u+40-fabs(v)) / (.23*fmax(0,u)+32));
 double d=hypot(x-467,y-514);
 beam[k]=255*cone;flare[k]=255*exp(-d*d/3600.);
 // Preserve the exact geometry of the lens barrel, booth and floor across both exposures.
 double blend=smooth((x-389.)/55)*smooth((874.-y)/90);
 if(x>=407 && x<482 && y>475 && y<553) {
    double h=fabs(y-515.),edge=469-6*pow(h/24.,2);
    double barrel=smooth((x-407.)/12)*smooth((edge+1-x)/2.)*smooth((23+3*smooth((x-438.)/11.)-h)/2.);
    double shade=smooth((x-434.)/27.);
    double glass=plate[k]*(1-shade*.91);
    double off=plate[k]*(1-blend)+blend*dark[k];
    dark[k]=off*(1-barrel)+glass*barrel;
    blend=1;
 }
 dark[k]=(1-blend)*plate[k]+blend*dark[k];
 }
 for(int f=0;f<288;f++)@autoreleasepool{
 if(plates ? f!=0 && f!=60 : argc>3 && f!=atoi(argv[3]))continue;
 double t=f/24.,p=phase(t);
 double fl=.987-.016*rnd()+.008*sin(t*16.8);
 double on=smooth((t-.155)/.22);
 double roll=1-smooth((f-57.)/5.);
 double shade=on*fl*(1-.24*exp(-pow((f-58.)/1.1,2)));
 double pulse=.05*sin(t*19.8)+.06*(rnd()-.5);
 double strike=.18*exp(-pow((f-8.)/1.2,2));
 for(int k=0;k<N;k++){
    double a=dark[k],b=plate[k],power=shade+(pulse*on)*beam[k]/255.+strike;
    double light=sqrt(fmax(0,a*a+power*(b*b-a*a)));
    buf[k]=fmin(255,light+flare[k]*on*(.07+strike));
 }
 // Equal linear speed, increasing take-up radius and decreasing supply.
 double distance=plates?0:p*164,dr=.082/PI;
 double r1=sqrt(72*72-dr*distance),r2=sqrt(35*35+dr*distance);
 if(plates && argc>4 && f==60){
    // Leave the bare spindle and guide behind when the carrier lifts the supply reel.
    paint(.06,1);dot(221,321,18);dot(149,507,7);
    paint(.38,1);ring(221,321,13,2);dot(221,321,4);ring(149,507,5,1.2);
    fwrite(buf,1,N,stdout);
    break;
 }
 if(plates && argc>4)continue;
 feed(221,321,r1-1.6,149,507,distance,plates);
 feed(409,363,r2-1.6,350,474,-distance,plates);
 // Supply the native UI with matching dark and lit plates. Live reels, text
 // and the session-specific QR are painted separately in GPUI.
 if(plates){
    paint(.07,1);dot(221,321,72);dot(409,363,35);
    paint(.205,.84);
    for(double r=28;r<71;r+=2.6)ring(221,321,r,.76);
    for(double r=19;r<34;r+=1.8)ring(409,363,r,.76);
    fwrite(buf,1,N,stdout);
    continue;
 }
 reel(221,321,119,r1*125/119,.25-2*distance/(72+r1));
 reel(409,363,77,r2*125/77,-.17+2*distance/(35+r2));
 if(f>=10 && f<58)leader(f-10);
 if(f>=60)card();
 for(int i=0;i<460;i++){
 double z=(i%21)/21.;
 double x=467+fmod(i*135.757+10*t+12*cos(i*.9+t*.52),363);
 double y=160+fmod(i*99.33+320-t*(4+9*z)+15*sin(i+t*.72),656);
 double b=beam[(int)y*W+(int)x]/255.;
 if(b>.025){paint(1,b*on*(.16+.54*z)*(.7+.3*sin(7.*i+t*3)));dot(x,y,.44+z*z*1.41);}
 }
 for(int i=0;i<28+roll*40;i++){
 double x=805+rnd()*758,y=105+rnd()*640;
 if(f>=60 && fabs(x-1190)<207 && fabs(y-460)<200)continue;
 paint(.01,(.08+.29*rnd())*on);
 double sz=.34+pow(rnd(),6)*3.1;line(x,y,x+sz*.54,y+sz*1.4,sz);
 }
 for(int j=0;j<4;j++){
 double x=(j%2?1450:861)+45*sin(j*77+t*1.13)+rnd()*2;
 paint(0,on*(.06+rnd()*.15));line(x,100,x+4+rnd(),739,.83);}
 if(f==25||f==41||f==57){paint(0,.34);line(808,139,1563,145,5);}
 for(int k=0;k<N;k++){
 int v=buf[k],n=(int)(rng()&7)-3;
 if(v<50)n/=3;v+=n;buf[k]=v>255?255:(v<0?0:v);
 }
 fwrite(buf,1,N,stdout);
 }
}return 0;}
