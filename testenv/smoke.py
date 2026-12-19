#!/usr/bin/env python3
import socket, time, re
s = socket.create_connection(("127.0.0.1", 6667)); s.setblocking(False)
buf = b""
def w(l): s.sendall((l + "\r\n").encode())
def rd(sec):
    global buf
    end = time.time() + sec; out = []
    while time.time() < end:
        try:
            d = s.recv(65536)
            if not d: break
            buf += d
        except BlockingIOError: time.sleep(0.05)
    *lines, buf = buf.split(b"\r\n")
    return [l.decode(errors="replace") for l in lines]
w("NICK tester"); w("USER t 0 * :t"); rd(1)
w("JOIN #movies"); w("JOIN #music"); rd(1)
w("PRIVMSG #movies :@find big"); w("PRIVMSG #music :@find big")
for l in rd(1.5):
    if "xdcc send" in l: print(l)
w("PRIVMSG MusicBot :xdcc send #2")
dcc = None
for l in rd(2):
    m = re.search(r"DCC SEND (\S+) (\d+) (\d+) (\d+)", l)
    if m: dcc = m.groups(); print("DCC", dcc)
name, ip, port, size = dcc
c = socket.create_connection(("127.0.0.1", int(port))); got = 0
while got < int(size):
    d = c.recv(65536)
    if not d: break
    got += len(d); c.sendall((got & 0xffffffff).to_bytes(4, "big"))
print("received", got, "of", size)
