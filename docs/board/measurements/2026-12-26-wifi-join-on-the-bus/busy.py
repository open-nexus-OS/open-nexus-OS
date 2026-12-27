# Keeps the air busy from the desk: datagrams over its own WiFi, about 30 Mbit/s.
# busy.py <the board's address on the cable> <seconds> <the desk's WiFi interface>
import socket, sys, time
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); s.setsockopt(socket.SOL_SOCKET, 25, sys.argv[3].encode())
end = time.monotonic() + float(sys.argv[2]); n = 0
while time.monotonic() < end:
    for _ in range(14):
        try: s.sendto(bytes(1400), (sys.argv[1], 9)); n += 1
        except OSError: time.sleep(0.01)
    time.sleep(0.005)
print('datagrams', n)
