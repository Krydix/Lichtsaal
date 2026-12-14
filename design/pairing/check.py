import subprocess
bits=open('demo-qr.txt').read().split()[1]
p=subprocess.Popen(['ffmpeg','-loglevel','error','-i','../Lichtsaal-Reel-02.mp4','-vf','crop=300:300:1040:310','-pix_fmt','gray','-f','rawvideo','-'],stdout=subprocess.PIPE)
count=0
for f in range(288):
 frame=p.stdout.read(90000)
 assert len(frame)==90000
 if f>=60:
  for i,b in enumerate(bits):
   val=frame[(10+10*(i//29))*300+10+10*(i%29)]
   assert (val<115 if b=='1' else val>155),(f,i,b,val)
  count+=1
print(count,'frames correct')
