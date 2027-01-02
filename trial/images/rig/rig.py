"""Runs a picture fetcher against servers and proxies on loopback, and says what it got wrong.

    python3 rig.py --certificates <dir> [--sandbox] [--no-https-proxies] [--system-store] <program>

Each case gives the program an address and an environment, and says what must come of it. Every
server, proxy and port is this script's own. With --sandbox, on macOS, the program can reach those
ports and nothing else, and can read nothing under the home directory. --no-https-proxies expects a
program that refuses a proxy reached over HTTPS. --system-store leaves the program to find the test
authority where the system keeps its own, and does not name it in the environment.
"""

import argparse
import base64
import os
import re
import shutil
import socket
import ssl
import struct
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor

MOST = 8 * 1024 * 1024
PNG = b"\x89PNG\r\n\x1a\n" + struct.pack(">I4sIIBBBBB", 13, b"IHDR", 640, 480, 8, 6, 0, 0, 0)
LOGIN = "harbour:p@ss"

ports = {}
asked = []  # (proxy, what it was asked for)


def listening(name, handle):
    listener = socket.create_server(("127.0.0.1", 0), backlog=64)
    ports[name] = listener.getsockname()[1]

    def serve():
        while True:
            conn, _ = listener.accept()
            threading.Thread(target=quietly, args=(handle, conn), daemon=True).start()

    threading.Thread(target=serve, daemon=True).start()


def quietly(handle, conn):
    try:
        conn.settimeout(30)
        handle(conn)
    except (OSError, ssl.SSLError, ValueError):
        pass
    finally:
        conn.close()


def head_of(conn):
    said = b""
    while not said.endswith(b"\r\n\r\n"):
        byte = conn.recv(1)
        if not byte:
            raise ValueError("no request")
        said += byte
    return said.decode("latin-1")


def answer(conn, status, headers, body=b""):
    lines = "".join(f"{k}: {v}\r\n" for k, v in headers.items())
    conn.sendall(f"HTTP/1.1 {status}\r\n{lines}Connection: close\r\n\r\n".encode() + body)


def site(conn):
    target = head_of(conn).split(" ")[1]
    target = re.sub(r"^http://[^/]+", "", target)
    step = re.fullmatch(r"/hops/(\d+)", target)
    whole = {"Content-Type": "image/png", "Content-Length": len(PNG)}
    if target in ("/a.png", "/hops/0"):
        answer(conn, "200 OK", whole, PNG)
    elif step:
        answer(conn, "302 Found", {"Location": f"/hops/{int(step[1]) - 1}", "Content-Length": 0})
    elif target in places:
        answer(conn, "302 Found", {"Location": places[target](), "Content-Length": 0})
    elif target == "/largest":
        answer(conn, "200 OK", {"Content-Length": MOST}, PNG.ljust(MOST, b"\0"))
    elif target == "/too-large":
        answer(conn, "200 OK", {"Content-Length": MOST + 1}, PNG.ljust(MOST + 1, b"\0"))
    elif target == "/too-large-unsaid":
        answer(conn, "200 OK", {}, PNG.ljust(MOST + 1, b"\0"))
    elif target == "/too-large-chunked":
        chunk = b"10000\r\n" + b"\0" * 65536 + b"\r\n"
        answer(conn, "200 OK", {"Transfer-Encoding": "chunked"})
        for _ in range(MOST // 65536 + 1):
            conn.sendall(chunk)
        conn.sendall(b"0\r\n\r\n")
    elif target == "/chunked":
        answer(conn, "200 OK", {"Transfer-Encoding": "chunked"}, b"%x\r\n%s\r\n0\r\n\r\n" % (len(PNG), PNG))
    elif target == "/drip":
        answer(conn, "200 OK", {"Content-Length": 1000})
        for byte in PNG.ljust(1000, b"\0"):
            conn.sendall(bytes([byte]))
            time.sleep(0.5)
    elif target == "/silent":
        time.sleep(25)
    elif target == "/short":
        answer(conn, "200 OK", {"Content-Length": 1000}, PNG)
    elif target == "/page":
        answer(conn, "200 OK", {"Content-Length": 21}, b"<html>Moorings</html>")
    else:
        answer(conn, "404 Not Found", {"Content-Length": len(PNG)}, PNG)


places = {
    "/to-http": lambda: f"http://127.0.0.1:{ports['plain']}/a.png",
    "/to-https": lambda: f"https://127.0.0.1:{ports['good']}/a.png",
    "/to-expired": lambda: f"https://127.0.0.1:{ports['expired']}/a.png",
    "/to-picture": lambda: "https://picture.test/a.png",
    "/to-file": lambda: "file:///etc/hosts",
    "/to-ftp": lambda: "ftp://127.0.0.1/a.png",
    "/to-user": lambda: f"http://harbour:secret@127.0.0.1:{ports['plain']}/a.png",
    "/to-bare-user": lambda: f"http://harbour@127.0.0.1:{ports['plain']}/a.png",
}


def over_tls(context, handle):
    def handled(conn):
        with context.wrap_socket(conn, server_side=True) as secure:
            handle(secure)
            try:
                secure.unwrap()
            except (OSError, ssl.SSLError):
                pass

    return handled


def pump(source, sink):
    try:
        while data := source.recv(65536):
            sink.sendall(data)
    except (OSError, ssl.SSLError):
        pass
    try:
        sink.shutdown(socket.SHUT_WR)
    except OSError:
        pass


def proxy(name, login=None):
    """An HTTP proxy that knows the made-up hosts, and where on loopback each one is."""

    def handle(conn):
        head = head_of(conn)
        method, target, _ = head.split("\r\n")[0].split(" ")
        asked.append((name, f"{method} {target}"))
        if login:
            wanted = "basic " + base64.b64encode(login.encode()).decode()
            given = re.search(r"(?im)^proxy-authorization: *(.*?)\r$", head)
            if not given or given[1].lower() != wanted.lower():
                return answer(conn, "407 Proxy Authentication Required", {"Proxy-Authenticate": "Basic", "Content-Length": 0})
        where = target if method == "CONNECT" else re.match(r"http://([^/]+)", target)[1]
        host, _, port = where.partition(":")
        known = {
            "picture.test": "plain" if method != "CONNECT" or port == "80" else "good",
            "expired.test": "expired",
            "other.test": "elsewhere",
        }
        to = ports[known[host]] if host in known else int(port)
        if host not in known and (host != "127.0.0.1" or to not in ports.values()):
            return answer(conn, "403 Forbidden", {"Content-Length": 0})
        with socket.create_connection(("127.0.0.1", to)) as far:
            if method == "CONNECT":
                conn.sendall(b"HTTP/1.1 200 Connection established\r\n\r\n")
            else:
                far.sendall(head.encode("latin-1"))
            threading.Thread(target=pump, args=(far, conn), daemon=True).start()
            pump(conn, far)
            time.sleep(0.2)

    return handle


def start(certificates):
    def context(name, most=None):
        made = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        made.minimum_version = ssl.TLSVersion.TLSv1_2 if most else ssl.TLSVersion.TLSv1_3
        if most:
            made.maximum_version = most
        made.load_cert_chain(f"{certificates}/{name}.pem", f"{certificates}/{name}.key")
        return made

    listening("plain", site)
    for name in ("good", "expired", "early", "elsewhere", "unknown", "itself"):
        listening(name, over_tls(context(name), site))
    listening("old", over_tls(context("good", ssl.TLSVersion.TLSv1_2), site))
    listening("mute", lambda conn: time.sleep(25))
    listening("proxy", proxy("proxy"))
    listening("proxy-login", proxy("proxy-login", LOGIN))
    listening("proxy-tls", over_tls(context("good"), proxy("proxy-tls")))
    listening("proxy-tls-expired", over_tls(context("expired"), proxy("proxy-tls-expired")))
    closed = socket.create_server(("127.0.0.1", 0))
    ports["closed"] = closed.getsockname()[1]
    closed.close()


def cases():
    plain, good = f"http://127.0.0.1:{ports['plain']}", f"https://127.0.0.1:{ports['good']}"
    at = lambda name: f"127.0.0.1:{ports[name]}"
    through = {"HTTPS_PROXY": f"http://{at('proxy')}"}
    login = "harbour:p%40ss@"
    # name, address, environment, what the program must say of it
    return [
        ("HTTPS over TLS 1.3", f"{good}/a.png", {}, "fetched"),
        ("HTTP", f"{plain}/a.png", {}, "fetched"),
        ("a chunked answer", f"{good}/chunked", {}, "fetched"),
        ("ten redirects", f"{good}/hops/10", {}, "fetched"),
        ("eleven redirects", f"{good}/hops/11", {}, "TooManyRedirects|code: 47"),
        ("a redirect from HTTP to HTTPS", f"{plain}/to-https", {}, "fetched"),
        ("a redirect from HTTPS to HTTP", f"{good}/to-http", {}, "fetched"),
        ("an expired certificate", f"https://{at('expired')}/a.png", {}, "has expired|CertError.Expired"),
        ("a certificate not yet valid", f"https://{at('early')}/a.png", {}, "not yet valid|NotYetValid"),
        ("a certificate for another host", f"https://{at('elsewhere')}/a.png", {}, "NameMismatch|no alternative certificate subject name|does not match"),
        ("a certificate from an unknown authority", f"https://{at('unknown')}/a.png", {}, "UnknownIssuer|unable to get local issuer"),
        ("a certificate that signs itself", f"https://{at('itself')}/a.png", {}, "UnknownIssuer|self[- ]signed"),
        ("a redirect to an expired certificate", f"{good}/to-expired", {}, "has expired|CertError.Expired"),
        ("a server with TLS 1.2 only", f"https://{at('old')}/a.png", {}, "Alert { code: 70|code: 35"),
        ("an address with a user and password", f"http://harbour:secret@{at('plain')}/a.png", {}, "Refused.Address"),
        ("an address with a user", f"http://harbour@{at('plain')}/a.png", {}, "Refused.Address"),
        ("an address with an empty user", f"http://@{at('plain')}/a.png", {}, "Refused.Address"),
        ("a redirect to a user and password", f"{good}/to-user", {}, "Address|code: 67"),
        ("a redirect to a user", f"{good}/to-bare-user", {}, "Address|code: 67"),
        ("a file address", "file:///etc/hosts", {}, "Refused.Address"),
        ("an FTP address", f"ftp://{at('plain')}/a.png", {}, "Refused.Address"),
        ("an address with no scheme", f"{at('plain')}/a.png", {}, "Refused.Address"),
        ("a redirect to a file", f"{good}/to-file", {}, "Address|code: 1,"),
        ("a redirect to FTP", f"{good}/to-ftp", {}, "Address|code: 1,"),
        ("the largest picture", f"{good}/largest", {}, "fetched"),
        ("a byte too many", f"{good}/too-large", {}, "TooLarge"),
        ("a byte too many, with no length given", f"{good}/too-large-unsaid", {}, "TooLarge"),
        ("too many bytes, chunked", f"{good}/too-large-chunked", {}, "TooLarge"),
        ("a picture that drips in", f"{good}/drip", {}, "TooSlow"),
        ("a server that never answers", f"{good}/silent", {}, "TooSlow"),
        ("a server that never shakes hands", f"https://{at('mute')}/a.png", {}, "TooSlow"),
        ("a picture cut short", f"{good}/short", {}, "truncated|code: 18"),
        ("a page", f"{good}/page", {}, "not a PNG"),
        ("a missing picture", f"{good}/gone", {}, "404"),
        ("HTTPS through a proxy", "https://picture.test/a.png", through, "fetched"),
        ("HTTP through a proxy", "http://picture.test/a.png", through, "fetched"),
        ("HTTPS through HTTP_PROXY", "https://picture.test/a.png", {"HTTP_PROXY": f"http://{at('proxy')}"}, "fetched"),
        ("HTTPS through ALL_PROXY", "https://picture.test/a.png", {"ALL_PROXY": at("proxy")}, "fetched"),
        ("ten redirects through a proxy", "https://picture.test/hops/10", through, "fetched"),
        ("a redirect to another host through a proxy", "http://picture.test/to-picture", through, "fetched"),
        ("an expired certificate through a proxy", "https://expired.test/a.png", through, "has expired|CertError.Expired"),
        ("a certificate for another host through a proxy", "https://other.test/a.png", through, "NameMismatch|no alternative certificate subject name|does not match"),
        ("an unknown authority through a proxy", f"https://{at('unknown')}/a.png", through, "UnknownIssuer|unable to get local issuer"),
        ("a redirect to a file through a proxy", "https://picture.test/to-file", through, "Address|code: 1,"),
        ("a proxy with a password", "https://picture.test/a.png", {"HTTPS_PROXY": f"http://{login}{at('proxy-login')}"}, "fetched"),
        ("a proxy refused its password", "https://picture.test/a.png", {"HTTPS_PROXY": f"http://{at('proxy-login')}"}, "407"),
        ("a host in NO_PROXY", f"{good}/a.png", {**through, "NO_PROXY": "127.0.0.1"}, "fetched"),
        ("a proxy that never answers", "https://picture.test/a.png", {"HTTPS_PROXY": f"http://{at('mute')}"}, "TooSlow"),
        ("a proxy that is not there", "https://picture.test/a.png", {"HTTPS_PROXY": f"http://{at('closed')}"}, "does not answer|code: 7,"),
        ("a proxy reached over HTTPS", "https://picture.test/a.png", {"HTTPS_PROXY": f"https://{at('proxy-tls')}"}, "fetched"),
        ("HTTP through a proxy reached over HTTPS", "http://picture.test/a.png", {"HTTPS_PROXY": f"https://{at('proxy-tls')}"}, "fetched"),
        ("a proxy with an expired certificate", "https://picture.test/a.png", {"HTTPS_PROXY": f"https://{at('proxy-tls-expired')}"}, "has expired"),
    ]


def profile(scratch):
    reach = " ".join(f'(remote ip "localhost:{port}")' for port in sorted(set(ports.values())))
    return f"""(version 1)
(allow default)
(deny network*)
(allow network-outbound {reach})
(deny mach-lookup)
(allow mach-lookup (global-name "com.apple.system.opendirectoryd.libinfo"))
(deny signal)
(allow signal (target same-sandbox))
(deny process-info*)
(allow process-info* (target same-sandbox))
(deny mach-task-name)
(allow mach-task-name (target same-sandbox))
(deny sysctl-read (sysctl-name-prefix "kern.proc"))
(deny system-sched)
(deny ipc-posix-shm*)
(deny ipc-sysv-shm)
(deny file-read* (subpath "/Users") (subpath "/Volumes") (subpath "/cores") (subpath "/private/tmp")
  (subpath "/private/var") (subpath "/Library/Caches") (subpath "/Library/Logs") (subpath "/opt"))
(allow file-read* (subpath "/private/var/select") (subpath "/private/var/db/timezone"))
(allow file-read-metadata (path-ancestors "{scratch}"))
(deny file-read* file-ioctl (regex #"^/dev/tty"))
(deny file-write*)
(allow file-write* (literal "/dev/null"))
(allow file-read* (subpath "{scratch}"))
"""


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--certificates", required=True)
    parser.add_argument("--sandbox", action="store_true")
    parser.add_argument("--no-https-proxies", action="store_true")
    parser.add_argument("--system-store", action="store_true")
    parser.add_argument("--only", default="")
    parser.add_argument("program")
    told = parser.parse_args()
    start(told.certificates)
    with tempfile.TemporaryDirectory() as made:
        scratch = os.path.realpath(made)
        program = shutil.copy(told.program, f"{scratch}/program")
        authority = shutil.copy(f"{told.certificates}/trusted.pem", scratch)
        command = [program]
        if told.sandbox:
            with open(f"{scratch}/profile", "w") as rules:
                rules.write(profile(scratch))
            command = ["/usr/bin/sandbox-exec", "-f", f"{scratch}/profile", program]

        def run(case):
            name, address, environment, must = case
            if told.no_https_proxies and "https://" in environment.get("HTTPS_PROXY", ""):
                must = "over HTTPS is not supported"
            inherited = {"PATH": os.environ["PATH"], "HOME": scratch}
            if not told.system_store:
                inherited["SSL_CERT_FILE"] = authority
            began = time.monotonic()
            done = subprocess.run(
                command + [address],
                env=inherited | environment,
                cwd=scratch,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                start_new_session=True,
                timeout=40,
            )
            took = time.monotonic() - began
            said = done.stderr.decode(errors="replace").strip().replace("\n", " ")
            said = "".join(c if c.isprintable() else "?" for c in said)
            starts = "fetched" if must == "fetched" else "refused:"
            right = (done.returncode == 0) == (must == "fetched") and said.startswith(starts) and re.search(must, said)
            return name, right and took < 12, took, said

        chosen = [case for case in cases() if told.only in case[0]]
        with ThreadPoolExecutor(8) as pool:
            results = list(pool.map(run, chosen))
    wrong = 0
    for name, right, took, said in results:
        wrong += not right
        print(f"{'ok   ' if right else 'WRONG'} {name} | {took:.1f}s | {said[:170]}")
    print(f"{len(results) - wrong} of {len(results)} as they must be")
    if not told.only:
        past = [what for _, what in asked if what.endswith(f":{ports['good']}")]
        kept = ("proxy", f"CONNECT 127.0.0.1:{ports['unknown']}") in asked
        print(f"the host in NO_PROXY {'went through the proxy' if past else 'did not go through the proxy'}")
        print(f"the unknown authority was {'' if kept else 'not '}reached through the proxy")
        wrong += bool(past) + (not kept)
    sys.exit(wrong > 0)


main()
