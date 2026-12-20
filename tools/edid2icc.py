"""edid2icc: matrix/TRC ICC v2 display profile from a monitor's EDID (chromaticity + gamma).

usage: edid2icc.py <edid-hex | path-to-binary-edid> <out.icc>
On Amlogic Android boxes: adb shell cat /sys/class/amhdmitx/amhdmitx0/rawedid
On Linux: /sys/class/drm/card*-HDMI-A-1/edid
"""
import os, struct, sys
a = sys.argv[1]
edid = open(a, 'rb').read() if os.path.exists(a) else bytes.fromhex(a.strip()[:256])
name = 'Display'
for i in range(54, 126, 18):
    if edid[i:i+3] == b'\0\0\0' and edid[i+3] == 0xfc:
        name = edid[i+5:i+18].split(b'\n')[0].decode('ascii', 'replace').strip()
b = edid[25:35]
lo1, lo2 = b[0], b[1]
def c(hi, l): return ((hi << 2) | l) / 1024
rx=c(b[2],lo1>>6&3); ry=c(b[3],lo1>>4&3); gx=c(b[4],lo1>>2&3); gy=c(b[5],lo1&3)
bx=c(b[6],lo2>>6&3); by=c(b[7],lo2>>4&3); wx=c(b[8],lo2>>2&3); wy=c(b[9],lo2&3)
gamma = (edid[23]+100)/100
print(f"R {rx:.4f},{ry:.4f} G {gx:.4f},{gy:.4f} B {bx:.4f},{by:.4f} W {wx:.4f},{wy:.4f} gamma {gamma}")
def XYZ(x,y): return [x/y,1.0,(1-x-y)/y]
def inv(m):
    a,b_,c_,d,e,f,g,h,i=sum(m,[])
    det=a*(e*i-f*h)-b_*(d*i-f*g)+c_*(d*h-e*g)
    return [[(e*i-f*h)/det,(c_*h-b_*i)/det,(b_*f-c_*e)/det],[(f*g-d*i)/det,(a*i-c_*g)/det,(c_*d-a*f)/det],[(d*h-e*g)/det,(b_*g-a*h)/det,(a*e-b_*d)/det]]
def mul(m,v): return [sum(m[r][k]*v[k] for k in range(3)) for r in range(3)]
P=[XYZ(rx,ry),XYZ(gx,gy),XYZ(bx,by)]; M=[[P[j][i] for j in range(3)] for i in range(3)]
W=XYZ(wx,wy); S=mul(inv(M),W)
cols=[[M[r][j]*S[j] for r in range(3)] for j in range(3)]  # XYZ of R,G,B (white = W)
# Bradford adapt to D50
Br=[[0.8951,0.2664,-0.1614],[-0.7502,1.7135,0.0367],[0.0389,-0.0685,1.0296]]
D50=[0.9642,1.0,0.8249]; cs=mul(Br,W); cd=mul(Br,D50)
def mm(a,b): return [[sum(a[i][k]*b[k][j] for k in range(3)) for j in range(3)] for i in range(3)]
A=mm(inv(Br),mm([[cd[0]/cs[0],0,0],[0,cd[1]/cs[1],0],[0,0,cd[2]/cs[2]]],Br))
cols=[mul(A,v) for v in cols]
s15=lambda v: struct.pack('>i',round(v*65536))
def xyz(v): return b'XYZ '+b'\0'*4+b''.join(s15(x) for x in v)
def curv(g): return b'curv'+b'\0'*4+struct.pack('>IH',1,round(g*256))+b'\0\0'
def desc(t):
    t=t.encode()+b'\0'
    return b'desc'+b'\0'*4+struct.pack('>I',len(t))+t+b'\0'*12+b'\0'*67
def text(t): return b'text'+b'\0'*4+t.encode()+b'\0'
tags=[(b'desc',desc(f'{name} (from EDID)')),(b'cprt',text('generated from EDID')),
 (b'wtpt',xyz(D50)),(b'rXYZ',xyz(cols[0])),(b'gXYZ',xyz(cols[1])),(b'bXYZ',xyz(cols[2])),
 (b'rTRC',curv(gamma)),(b'gTRC',curv(gamma)),(b'bTRC',curv(gamma)),
 (b'chad',b'sf32'+b'\0'*4+b''.join(s15(x) for x in sum(A,[])))]
off=128+4+12*len(tags); table=b''; data=b''
for sig,d in tags:
    while (off+len(data))%4: data+=b'\0'
    table+=sig+struct.pack('>II',off+len(data),len(d)); data+=d
body=struct.pack('>I',len(tags))+table+data
size=128+len(body)
hdr=struct.pack('>I',size)+b'appl'+bytes([2,0x40,0,0])+b'mntrRGB XYZ '+struct.pack('>6H',2026,1,1,0,0,0)+b'acspAPPL'+b'\0'*4+b'\0'*4+b'\0'*4+b'\0'*8+struct.pack('>I',0)+s15(0.9642)+s15(1.0)+s15(0.8249)+b'\0'*4+b'\0'*16+b'\0'*28
assert len(hdr)==128
open(sys.argv[2],'wb').write(hdr+body)
