# SPDX-License-Identifier: Apache-2.0
# Measurement instrument: passes frames between a local TCP port and the test module; ends when the desk hangs up or after 5 min
import socket,os,struct
s=socket.socket(); s.setsockopt(socket.SOL_SOCKET,socket.SO_REUSEADDR,1); s.bind(('127.0.0.1',5599)); s.listen(1); s.settimeout(300)
c,_=s.accept(); c.settimeout(300); c.setsockopt(socket.IPPROTO_TCP,socket.TCP_NODELAY,1)
fd=os.open('/dev/sdlink',os.O_RDWR)
def take(n):
    b=b''
    while len(b)<n:
        x=c.recv(n-len(b))
        if not x: raise SystemExit
        b+=x
    return b
while True:
    n,=struct.unpack('<I',take(4)); f=take(n)
    try: os.write(fd,f); r=os.read(fd,1<<20)
    except OSError as e: r=b''; print('exec',e.errno,flush=True)
    c.sendall(struct.pack('<I',len(r))+r)
