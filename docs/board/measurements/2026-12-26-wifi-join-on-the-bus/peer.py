# The desk's end: the first byte says what follows: 'd' = send 8 MB, 'u' = take until the end.
import socket, sys, threading
s = socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
s.bind((sys.argv[1], 12600)); s.listen(4); s.settimeout(90)
try:
    while True:
        c, _ = s.accept(); c.settimeout(30)
        what = c.recv(1)
        if what == b'd':
            c.sendall(bytes(8 << 20))
        else:
            n = 0
            while (b := c.recv(65536)): n += len(b)
            print('taken', n)
        c.close()
        if what == b'q': break
except (TimeoutError, OSError) as e:
    print('peer ends', type(e).__name__)
