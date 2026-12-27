# Reads the recording on the board. Prints no address, name, key or frame body: a run of bytes that
# occurs in one of them is masked, a frame is its kind and its length.
import re, struct, subprocess, sys, collections
raw = open('/root/rec/raw', 'rb').read()
marks = [(int(l.split(' ', 1)[0]), l.split(' ', 1)[1]) for l in open('/root/rec/marks').read().splitlines()]
at = {n.split(' ')[0] + ('2' if n.startswith(('quiet', 'echo', 'down', 'up')) else ''): t for t, n in marks}
recs = []; p = 0
while p + 32 <= len(raw):
    t, op, arg, resp, err, n, kind = struct.unpack_from('<QIIIiII', raw, p); p += 32
    recs.append((t, op, arg, resp, err, kind, raw[p:p + n])); p += n
own = bytes.fromhex(open('/sys/class/net/wlan0/address').read().strip().replace(':', ''))
hide = {own}
FC = {0: 'assoc-req', 1: 'assoc-rsp', 4: 'probe-req', 5: 'probe-rsp', 8: 'beacon', 10: 'disassoc', 11: 'auth', 12: 'deauth', 13: 'action'}
def cmd53(arg): return arg >> 31, (arg >> 28) & 7, (arg >> 27) & 1, (arg >> 9) & 0x1ffff, arg & 0x1ff
def tx(r):
    w, f, _, a, _ = cmd53(r[2])
    return r[1] == 53 and w and f == 1 and a & 0x10000 and len(r[6]) >= 32
# the addresses of the frames sent, and the names in probes and association requests
for r in recs:
    if not tx(r): continue
    w0 = struct.unpack_from('<I', r[6])[0]; ch = w0 >> 16 & 15; h = 48 if w0 >> 22 & 1 else 24
    if ch == 12: continue
    fr = r[6][h:]
    if len(fr) > 24 and fr[0] & 3 == 0:
        for o in (4, 10, 16):
            a = fr[o:o + 6]
            if a != b'\xff' * 6: hide.add(a)
        if fr[0] in (0x00, 0x20, 0x40):
            o = 24 + {0x00: 4, 0x20: 10, 0x40: 0}[fr[0]]
            if fr[o:o + 1] == b'\0' and fr[o + 1]: hide.add(fr[o + 2:o + 2 + fr[o + 1]])
pieces = set()
for h in hide:
    for i in range(len(h) - 2):
        if h[i:i + 3].strip(b'\0') and h[i:i + 3] != b'\xff' * 3: pieces.add(h[i:i + 3])
def show(b, most=200):
    m = bytearray(len(b))
    for i in range(len(b) - 2):
        if bytes(b[i:i + 3]) in pieces: m[i] = m[i + 1] = m[i + 2] = 1
    s = ''.join('..' if m[i] else '%02x' % b[i] for i in range(min(len(b), most)))
    return ' '.join(s[i:i + 8] for i in range(0, len(s), 8)) + ('…' if len(b) > most else '')
def reg(v, n):
    b = v.to_bytes(n, 'little')
    return '<addr>' if any(b[i:i + 2] in h for h in hide for i in range(n - 1) if b[i:i + 2] not in (b'\0\0', b'\xff\xff')) and n == 4 and any(b[:3] == q or b[1:] == q for q in pieces) else '%0*x' % (2 * n, v)
if __name__ == '__main__':
    what = sys.argv[1]; T0 = at['join']
    lo, hi = [float(x) for x in sys.argv[2].split(',')]
    last = None; polls = 0
    for r in recs:
        ms = (r[0] - T0) / 1e6
        if not lo <= ms <= hi: continue
        t, op, arg, resp, err, kind, d = r
        if op == 52:
            if 'r' in what: print('%9.2f cmd52 %s %05x=%02x' % (ms, 'w' if arg >> 31 else 'r', (arg >> 9) & 0x1ffff, (arg & 255) if arg >> 31 else resp & 255))
            continue
        if op != 53: print('%9.2f cmd%d' % (ms, op)); continue
        w, f, blk, a, cnt = cmd53(arg)
        if tx(r):
            w0 = struct.unpack_from('<I', d)[0]; ch = w0 >> 16 & 15; h = 48 if w0 >> 22 & 1 else 24
            say = (a & 0xfff) * 8
            if ch == 12:
                c = d[24:32]; cat, cls, fn, seq = c[0] & 3, c[0] >> 2, c[1], c[3]
                ln = struct.unpack_from('<H', c, 4)[0]; body = d[32:24 + (ln & 0x3fff)]
                sec = (cat, cls) in ((1, 0xA), (1, 0x1)) or (cat, cls, fn) in ((1, 9, 1),)
                if 'c' in what: print('%9.2f H2C  %d.%x.%x len=%d ack=%d bus=%d say=%d %s' % (ms, cat, cls, fn, len(body), ln >> 14, len(d), say, show(body[:8]) + ' <rest hidden>' if sec else show(body)))
            elif 't' in what:
                fr = d[h:]; info = struct.unpack_from('<%dI' % (h // 4), d)
                words = ' '.join('%08x' % x if i not in (4, 5) else ('pn+' if x else '0') for i, x in enumerate(info))
                fc = fr[0]; ty = fc >> 2 & 3
                k = FC.get(fc >> 4, '?%x' % (fc >> 4)) if ty == 0 else 'data%x' % (fc >> 4) if ty == 2 else 'ctl%x' % (fc >> 4)
                print('%9.2f TX   ch=%d %s fc1=%02x len=%d bus=%d say=%d | %s' % (ms, ch, k, fr[1], info[2] & 0x3fff, len(d), say, words))
        elif w and 'r' in what:
            v = int.from_bytes(d[:4], 'little') if len(d) <= 4 else None
            print('%9.2f WR   %05x %s' % (ms, a, reg(v, len(d)) if v is not None else show(d, 32)))
        elif not w and a == 0x1f00:
            if 'e' not in what: continue
            q = 0
            while q + 16 <= len(d):
                w0 = struct.unpack_from('<I', d, q)[0]; n = w0 & 0x3fff
                if not n: break
                hh = (32 if w0 >> 31 else 16) + (w0 >> 28 & 7) * 8 + (w0 >> 14 & 3) * 2; ty = w0 >> 24 & 15; b = d[q + hh:q + hh + n]
                if ty == 10 and len(b) >= 8: print('%9.2f C2H  %d.%x.%x len=%d %s' % (ms, b[0] & 3, b[0] >> 2, b[1], n, show(b[8:], 48)))
                elif ty == 0 and len(b) > 24 and b[0] & 0xc == 0 and b[0] >> 4 not in (8, 5, 4): print('%9.2f RX   %s len=%d' % (ms, FC.get(b[0] >> 4, '?'), n))
                elif ty == 0 and len(b) > 24 and b[0] & 0xc == 8 and hi - lo < 1500: print('%9.2f RX   data%x fc1=%02x len=%d head=%d' % (ms, b[0] >> 4, b[1], n, hh))
                q += (hh + n + 7) & ~7
        elif not w and 'p' in what and len(d) == 4: print('%9.2f RD   %05x %s' % (ms, a, reg(int.from_bytes(d, 'little'), 4)))
