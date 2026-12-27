# On the board: leave, join, lease, quiet, echo, down, up, quiet. Prints marks in the recorder's clock.
import os, socket, subprocess, sys, time
peer = os.environ['PEER']; marks = []
def mark(n): marks.append((time.monotonic_ns(), n))
def sh(c, t=60): return subprocess.run(c, shell=True, capture_output=True, text=True, timeout=t)
def link():
    s = socket.socket(); s.setsockopt(socket.SOL_SOCKET, 25, b'wlan0'); s.settimeout(20); s.connect((peer, 12600)); return s
def leased():
    return 'inet ' in sh('ip -4 addr show dev wlan0').stdout
try:
    mark('before'); time.sleep(3)
    mark('leave'); sh('nmcli dev disconnect wlan0'); time.sleep(3)
    mark('join'); r = sh('nmcli dev connect wlan0', 90)
    mark('joined rc=%d lease=%d' % (r.returncode, leased())); time.sleep(5)
    mark('quiet done')
    sh('ping -I wlan0 -c 20 -i 0.05 -s 1400 %s' % peer); mark('echo done')
    s = link(); s.sendall(b'd'); n = 0
    while n < 8 << 20:
        b = s.recv(65536)
        if not b: break
        n += len(b)
    s.close(); mark('down done bytes=%d' % n)
    s = link(); s.sendall(b'u' + bytes(4 << 20)); s.shutdown(1); s.recv(1); s.close(); mark('up done')
    time.sleep(3); mark('end')
finally:
    open('/root/rec/marks', 'w').write('\n'.join('%d %s' % m for m in marks))
    for t, n in marks: print('%9.1f ms %s' % ((t - marks[0][0]) / 1e6, n))
