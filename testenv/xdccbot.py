#!/usr/bin/env python3
"""Minimal local XDCC test bot. Usage: xdccbot.py NICK #channel [pack-prefix]
Commands (channel):  @find <term>   -> bot replies with matching packs (PRIVMSG to channel)
Commands (private):  xdcc send #N   -> bot offers the file via DCC SEND (active DCC)
Files are generated on the fly (deterministic pseudo-random bytes)."""
import socket, sys, struct, threading, time, hashlib

NICK, CHAN = sys.argv[1], sys.argv[2]
import os
HOST, PORT = os.environ.get("IRC_HOST", "127.0.0.1"), int(os.environ.get("IRC_PORT", "6667"))
DCC_IP = os.environ.get("XDCC_DCC_IP", "127.0.0.1")  # address offered in DCC SEND (LAN mode: this host's LAN IP)
DCC_BIND = "127.0.0.1" if DCC_IP == "127.0.0.1" else "0.0.0.0"
# channel search triggers (any of them works): "!s big", "!xdccfind big", "@find big", "@search big", "!search big"
TRIGGERS = ("@find ", "!s ", "!xdccfind ", "@search ", "!search ")
PASSIVE = os.environ.get("XDCC_PASSIVE") == "1"  # offer reverse (passive) DCC
PENDING = {}  # token -> (name, size)
RESUME_AT = {}  # active DCC: listening port -> resume position;  passive DCC: token -> position
NORESUME = os.environ.get("XDCC_NORESUME") == "1"  # ignore DCC RESUME (bot without resume support)
DROP_AT = int(os.environ.get("XDCC_DROP_AT", "0"))  # close the connection after N bytes, once per file
DROPPED = {}  # name -> time of the cut; a retry within DROP_RETRY_WINDOW is not cut again
DROP_RETRY_WINDOW = 20
QUEUE_DELAY = float(os.environ.get("XDCC_QUEUE_DELAY", "0"))  # seconds the bot keeps us "queued"
REPLY = os.environ.get("XDCC_REPLY", "channel")
RATE = int(os.environ.get("XDCC_RATE", "0"))  # bytes/s; 0 = fast (default). Slow mode for cancel tests.
CATALOG = {
    "movies": [("Big.Buck.Bunny.2008.1080p.mkv", 24_000_000), ("Sintel.2010.720p.mkv", 12_000_000),
               ("Tears.of.Steel.2012.1080p.mkv", 18_000_000)],
    "bulk": [(f"Bulk.Item.{i:03d}.bin", 100_000) for i in range(1, 81)],  # 80 hits for UI tests
    "risky": [("Free.Movie.2020.1080p.mp4.exe", 100_000), ("Setup.Tool.msi", 100_000), ("Holiday.Photo.jpg", 100_000)],  # S8 tests
    "eicar": [("Eicar.Test.File.txt", 68), ("Clean.Test.File.txt", 5000)],  # virus scan tests
    "stream": [("Stream.Test.Movie.webm", 0)],  # a real, playable WebM (made with ffmpeg); use with XDCC_RATE=150000
    "slow": [("Slow.Test.File.bin", 4_000_000)],  # use with XDCC_RATE=200000 (~20 s): cancel tests
    "passive": [("Passive.Test.File.bin", 3_000_000)],
    "flaky": [("Flaky.Test.File.bin", 3_000_000)],  # with XDCC_DROP_AT: first transfer is cut, resume finishes it
    "noresume": [("NoResume.Test.File.bin", 3_000_000)],  # with XDCC_DROP_AT + XDCC_NORESUME
    "queue": [("Queued.Test.File.bin", 2_000_000)],
    "music": [("Test.Artist-Demo.Album.2020.flac", 8_000_000), ("Big.Band-Live.Sessions.mp3", 4_000_000)],
}
files = CATALOG[next((k for k in CATALOG if k in CHAN), "movies")]

# Playback tests need a real movie: 30 s WebM (VP8 + Vorbis, ~2 MB) generated once with ffmpeg.
MEDIA = os.path.join(os.path.dirname(os.path.abspath(__file__)), ".media", "stream.webm")
if "stream" in CHAN:
    if not os.path.exists(MEDIA):
        import subprocess
        os.makedirs(os.path.dirname(MEDIA), exist_ok=True)
        try:
            subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=duration=30:size=640x360:rate=25",
                            "-f", "lavfi", "-i", "sine=frequency=440:duration=30", "-c:v", "libvpx", "-b:v", "500k", "-g", "25",
                            "-c:a", "libvorbis", "-shortest", MEDIA], check=True)
        except Exception as e:
            print("no test movie (needs ffmpeg with libvpx):", e)
    size = os.path.getsize(MEDIA) if os.path.exists(MEDIA) else 0
    files = [(n, size) for n, _ in files] if size else []


def ip_int(ip):
    return struct.unpack("!I", socket.inet_aton(ip))[0]


def serve_dcc(irc, to, idx):
    name, size = files[idx]
    if QUEUE_DELAY:
        irc.send(f"NOTICE {to} :You have been queued, position 1 of 1")
        time.sleep(QUEUE_DELAY)
    if PASSIVE:  # reverse DCC: port 0 + token, the client listens and tells us where to connect
        token = str(len(PENDING) + 1000)
        PENDING[token] = (name, size)
        irc.send(f"PRIVMSG {to} :\x01DCC SEND {name} 0 0 {size} {token}\x01")
        return
    srv = socket.socket(); srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind((DCC_BIND, 0)); srv.listen(1); srv.settimeout(30)
    port = srv.getsockname()[1]
    irc.send(f"PRIVMSG {to} :\x01DCC SEND {name} {ip_int(DCC_IP)} {port} {size}\x01")
    try:
        c, _ = srv.accept()
    except socket.timeout:
        return
    push_data(c, name, size, RESUME_AT.pop(port, 0))
    srv.close()


# The harmless EICAR antivirus test string, assembled at runtime so that this source file itself
# does not look like malware to scanners.
EICAR = ("X5O!P%@AP[4\\PZX54(P^)7CC)7}$" + "EICAR-STANDARD-ANTIVIRUS-TEST-FILE!" + "$H+H*").encode()


def gen(seed, pos, n):
    """Bytes pos..pos+n of the (deterministic) file: byte i = seed[i % 32]."""
    k = pos % 32
    return (seed * ((n + k) // 32 + 2))[k:k + n]


def push_data(c, name, size, start=0):
    seed = hashlib.sha256(name.encode()).digest()
    if name == "Stream.Test.Movie.webm":
        data = open(MEDIA, "rb").read()
        while start < len(data):
            c.sendall(data[start:start + 32768]); start += 32768
            time.sleep(32768 / RATE if RATE else 0.005)
            c.settimeout(0.001)
            try: c.recv(4096)
            except Exception: pass
        c.close(); return
    if name.startswith("Eicar"):
        c.sendall(EICAR[start:size]); time.sleep(0.2); c.close(); return
    sent = start
    while sent < size:
        n = min(65536, size - sent)
        c.sendall(gen(seed, sent, n)); sent += n
        time.sleep(n / RATE if RATE else 0.005)  # throttle so progress is observable
        if DROP_AT and sent >= DROP_AT and time.time() - DROPPED.get(name, 0) > DROP_RETRY_WINDOW:
            DROPPED[name] = time.time()  # simulate a broken connection (the retry gets through)
            c.close()
            return
        c.settimeout(0.001)
        try: c.recv(4096)  # drain ACKs
        except Exception: pass
    c.close()
    DROPPED.pop(name, None)  # finished: the next fresh download of this file may be cut again


def connect_back(ip, port, name, size, start=0):
    push_data(socket.create_connection((ip, port), timeout=10), name, size, start)


class Irc:
    def __init__(self):
        self.s = socket.create_connection((HOST, PORT)); self.f = self.s.makefile("r", encoding="utf-8", errors="replace")
    def send(self, l): self.s.sendall((l + "\r\n").encode())


irc = Irc()
irc.send(f"NICK {NICK}"); irc.send(f"USER {NICK} 0 * :XDCC test bot")
for line in irc.f:
    line = line.rstrip("\r\n")
    if line.startswith("PING"): irc.send("PONG " + line.split(" ", 1)[1]); continue
    p = line.split(" ", 3)
    if len(p) > 1 and p[1] == "001": irc.send(f"JOIN {CHAN}")
    if len(p) >= 4 and p[1] == "PRIVMSG":
        who = p[0][1:].split("!")[0]; target = p[2]; msg = p[3][1:]
        trig = next((t for t in TRIGGERS if msg.lower().startswith(t)), None)
        if target.startswith("#") and trig:
            term = msg[len(trig):].lower().split()
            for i, (n, sz) in enumerate(files):
                if all(t in n.lower() for t in term):
                    line_txt = f"/msg {NICK} xdcc send #{i+1}  [{sz/1e6:.1f}MB] {n}"
                    # XDCC_REPLY: channel (default) | notice | private  -> where the answer goes
                    irc.send({"notice": f"NOTICE {who} :{line_txt}", "private": f"PRIVMSG {who} :{line_txt}"}.get(REPLY, f"PRIVMSG {target} :{line_txt}"))
                    if len(files) > 20: time.sleep(0.01)
        elif not target.startswith("#") and msg.startswith("\x01DCC SEND ") and PASSIVE:
            f = msg.strip("\x01").split(" ")  # DCC SEND name ip port size token
            if len(f) >= 7 and f[6] in PENDING:
                name, size = PENDING.pop(f[6])
                ip = socket.inet_ntoa(struct.pack("!I", int(f[3])))
                threading.Thread(target=connect_back, args=(ip, int(f[4]), name, size, RESUME_AT.pop(f[6], 0)), daemon=True).start()
        elif not target.startswith("#") and msg.startswith("\x01DCC RESUME "):
            if NORESUME:
                continue  # a bot without resume support just does not answer
            f = msg.strip("\x01").split(" ")  # DCC RESUME name port pos [token]
            if len(f) >= 5:
                key = f[5] if len(f) > 5 else int(f[3])
                RESUME_AT[key] = int(f[4])
                irc.send(f"PRIVMSG {who} :\x01DCC ACCEPT " + " ".join(f[2:]) + "\x01")
        elif not target.startswith("#") and msg.lower().startswith("xdcc send #"):
            try:
                idx = int(msg.split("#")[1]) - 1
                if 0 <= idx < len(files): threading.Thread(target=serve_dcc, args=(irc, who, idx), daemon=True).start()
            except ValueError: pass
