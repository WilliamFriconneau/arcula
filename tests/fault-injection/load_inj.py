#!/usr/bin/env python3
"""Test de charge discriminant : instance jetable en tmpfs, delai injecte (LD_PRELOAD /tmp/fi.so) sur les
fsync/lectures/ecritures de ses fichiers, jamais sur le disque de l'hote. Base fictive de ~23 000 notes.
Usage : load_inj.py <dossier binaire> <synth> --fsync-ms N --read-ms N --write-ms N --seconds S [--janitor]"""
import re, argparse, http.client, json, os, shutil, socket, subprocess, sys, tempfile, threading, time, sqlite3

ap = argparse.ArgumentParser()
ap.add_argument("bin"); ap.add_argument("synth")
ap.add_argument("--fsync-ms", type=int, default=0); ap.add_argument("--read-ms", type=int, default=0); ap.add_argument("--write-ms", type=int, default=0)
ap.add_argument("--seconds", type=int, default=60); ap.add_argument("--warm", type=int, default=8)
ap.add_argument("--port", type=int, default=18871); ap.add_argument("--janitor", action="store_true")
ap.add_argument("--readers", type=int, default=8); ap.add_argument("--writers", type=int, default=2)
ap.add_argument("--wtimeout", type=int, default=130)
a = ap.parse_args()
TMP = tempfile.mkdtemp(prefix="inj-", dir="/tmp")
DB = os.path.join(TMP, "arcula.db"); PORT = a.port; FLAG = os.path.join(TMP, "delay.flag")
env = dict(os.environ, ARCULA_DB=DB)
ARC = os.path.join(a.bin, "arcula")
def run(*args): return subprocess.run([ARC, "--db", DB, *args], env=env, capture_output=True, text=True, check=True).stdout.strip()
run("init"); run("account", "create", "alice")
KEY = run("key", "create", "alice", "--expires-days", "1").split()[-1]
os.makedirs(os.path.join(TMP, "accounts", "alice"), exist_ok=True)
ACC = os.path.join(TMP, "accounts", "alice", "arcula.db")
subprocess.run([a.synth, ACC, "alice", "23000"], check=True)
sock_path = os.path.join(TMP, "notify.sock")
ns = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM); ns.bind(sock_path); ns.settimeout(0.5)
beats = []; stop = threading.Event()
def listen():
    while not stop.is_set():
        try:
            if ns.recv(64).startswith(b"WATCHDOG=1"): beats.append(time.time())
        except socket.timeout: pass
threading.Thread(target=listen, daemon=True).start()
senv = dict(env, NOTIFY_SOCKET=sock_path, WATCHDOG_USEC="30000000", LD_PRELOAD="/tmp/fi.so", FI_FLAG=FLAG, FI_DIR=TMP,
            FI_FSYNC_MS=str(a.fsync_ms), FI_READ_MS=str(a.read_ms), FI_WRITE_MS=str(a.write_ms))
if a.janitor:
    pass
proc = subprocess.Popen([ARC, "--db", DB, "serve", "--bind", f"127.0.0.1:{PORT}"], env=senv, stdout=subprocess.DEVNULL, stderr=open(os.path.join(TMP, "server.err"), "w"))
for _ in range(300):
    try:
        c = http.client.HTTPConnection("127.0.0.1", PORT, timeout=1); c.request("GET", "/healthz")
        if c.getresponse().status == 200: break
    except OSError: time.sleep(0.1)
else: sys.exit("ne demarre pas")
def mcp(tool, args, timeout=60):
    c = http.client.HTTPConnection("127.0.0.1", PORT, timeout=timeout)
    c.request("POST", "/mcp", json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": args}}),
              {"authorization": f"Bearer {KEY}", "content-type": "application/json"})
    r = c.getresponse(); return r.status, r.read()
for sp in ("inbox", "ingest"): mcp("space_create", {"name": sp, "label": sp})
# lecteurs de sonde externe : /healthz
health = []; lat = {"lecture": [], "ecriture": []}; reads = {"ok": 0, "busy": 0, "autre": 0}
writes = []  # (titre, issue, detail, duree)
lk = threading.Lock()
def reader(i):
    n = 0
    while not stop.is_set():
        n += 1; t = time.time()
        try:
            st, d = mcp("memory_search", {"query": "fictive", "limit": 20} if n % 2 else {"query": f"Note {n % 500}"}, 40)
            k = "ok" if st == 200 and b'"isError":true' not in d else ("busy" if st == 503 else "autre")
        except Exception: k = "autre"
        with lk: reads[k] += 1; lat["lecture"].append((time.time() - t) * 1000)
def writer(i):
    n = 0
    while not stop.is_set():
        n += 1; title = f"inj-{i}-{n}"; t = time.time(); det = ""
        try:
            st, d = mcp("memory_write", {"space": "inbox", "title": title, "body": "ecriture de test"}, a.wtimeout)
            if st == 200 and b'"isError":true' not in d and b'"error"' not in d: out = "ok"
            else:
                out = "refusee_busy" if st == 503 else ("inconnu_annonce" if b"inconnu" in d else "erreur"); det = f"t={time.time()-t0:.1f} {st} " + (re.search(rb"detail[^,]*", d).group(0).decode("utf8","ignore") if re.search(rb"detail[^,]*", d) else repr(d[:150]))
        except Exception as e: out = "client_timeout"; det = str(e)[:60]
        with lk: writes.append((title, out, det, time.time() - t)); lat["ecriture"].append((time.time() - t) * 1000)
        time.sleep(0.2)
def hz():
    while not stop.is_set():
        t = time.time()
        try:
            c = http.client.HTTPConnection("127.0.0.1", PORT, timeout=5); c.request("GET", "/healthz"); ok = c.getresponse().status == 200
        except Exception: ok = False
        with lk: health.append((time.time(), ok, (time.time() - t) * 1000))
        time.sleep(1)
def jan():
    time.sleep(a.warm + 3)
    while not stop.is_set():
        try: mcp("janitor_run", {}, 130)
        except Exception: pass
        time.sleep(10)
th = [threading.Thread(target=reader, args=(i,)) for i in range(a.readers)] + [threading.Thread(target=writer, args=(i,)) for i in range(a.writers)] + [threading.Thread(target=hz)]
if a.janitor: th.append(threading.Thread(target=jan))
t0 = time.time(); [t.start() for t in th]
time.sleep(a.warm); open(FLAG, "w").close(); tflag = time.time()
died = None
while time.time() - t0 < a.seconds:
    if proc.poll() is not None: died = proc.poll(); break
    time.sleep(0.5)
tend = time.time(); stop.set()
# gap des battements mesure sur la phase de delai
bt = sorted(b for b in beats if b >= tflag - 12)
gap = max([y - x for x, y in zip([tflag] + bt, bt + [tend])] or [0])
hz_fail = sum(1 for _, ok, _ in health if not ok and _ >= tflag) if False else sum(1 for tt, ok, _ in health if not ok and tt >= tflag)
hz_max = max([ms for tt, ok, ms in health if tt >= tflag] or [0])
[t.join(timeout=a.wtimeout + 5) for t in th]
try: os.remove(FLAG)
except OSError: pass
time.sleep(3)
alive = proc.poll() is None
try:
    dbc = sqlite3.connect("file:" + ACC + "?mode=ro", uri=True, timeout=10)
    titles = {json.loads(r[0]).get("title", "") for r in dbc.execute("select payload from events where kind='note_created'")}
except Exception as e: titles = set(); print("lecture base:", e)
cnt = {}
lost = []; wrong = []
for title, out, det, dur in writes:
    cnt[out] = cnt.get(out, 0) + 1
    present = title in titles
    if out == "ok" and not present: lost.append(title)
    if out in ("refusee_busy", "erreur", "client_timeout") and present: wrong.append((title, out))
unknown_present = sum(1 for t, o, _, _ in writes if o == "inconnu_annonce" and t in titles)
def pct(v, p):
    v = sorted(v); return round(v[min(len(v) - 1, int(len(v) * p))], 0) if v else None
res = {"binaire": a.bin, "delai_ms": {"fsync": a.fsync_ms, "lecture": a.read_ms, "ecriture": a.write_ms}, "duree_s": a.seconds,
       "processus_mort": died, "vivant_a_la_fin": alive, "ecart_max_battements_s": round(gap, 1),
       "tombe_sous_chien_de_garde_30s": bool(died is not None or gap > 30),
       "healthz_echecs": hz_fail, "healthz_max_ms": round(hz_max),
       "lectures": reads, "lecture_p50_ms": pct(lat["lecture"], .5), "lecture_p95_ms": pct(lat["lecture"], .95),
       "ecritures": cnt, "ecritures_ok_perdues": len(lost), "ecritures_refusees_mais_ecrites": len(wrong),
       "inconnu_annonce_dont_ecrites": unknown_present, "ecriture_max_s": round(max([w[3] for w in writes] or [0]), 1),
       "exemples_non_ok": [(w[0], w[1], w[2]) for w in writes if w[1] != "ok"][:6], "mauvaises": wrong[:5]}
print(json.dumps(res, indent=1, ensure_ascii=False))
proc.terminate()
try: proc.wait(10)
except Exception: proc.kill()
shutil.rmtree(TMP, ignore_errors=True)
