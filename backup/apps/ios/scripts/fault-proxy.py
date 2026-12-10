#!/usr/bin/env python3
"""A TCP proxy that injects network faults, for the iOS fault tests.

scripts/test-ios.sh starts it in front of the dev server and its object
store; the tests drive it through a small HTTP control API.

    fault-proxy.py --control 18486 \
        --route server:18484:127.0.0.1:18480 --route s3:18485:127.0.0.1:18482 \
        --restart-cmd 'docker compose ... restart server'

Each route forwards one listening port to a target. HTTP requests from the
client are parsed (request line, headers, Content-Length body), so a rule can
match one request; after a WebSocket upgrade the connection is piped raw.

Control API (every answer is JSON):

    POST /rule?route=R&mode=M&match=TEXT&count=N&...   add a rule
        mode=status  answer a matching request with &status=S (and
                     &retry_after=SECONDS), then close the connection
        mode=cut     forward, then reset the connection after &after=BYTES
                     more bytes in &dir=up (client to server) or down
        mode=delay   wait &ms=MS before each chunk of the connection
        mode=stall   forward, then stop the connection after &after=BYTES
                     more bytes in &dir=up or down until /release; the
                     request reached the server, its reply waits
        match: a substring of the request line ("POST /v1/sync ");
        min_length: only requests with a body of at least this many bytes
        count: how many requests the rule takes (default 1, -1: no limit)
    POST /release?route=R       stalled connections go on
    POST /hold?route=R&on=1|0   black hole: the open connections stay open
                     but nothing passes any more (half-open sockets); new
                     connections work
    POST /refuse?route=R&on=1|0  new connections are reset at once
    POST /drop?route=R           resets every open connection
    POST /restart                drops every connection and runs
                                 --restart-cmd (restarts the server)
    POST /reset                  removes every rule, hold, refuse and stall
    GET  /stats                  connections, matched rules and stalls
                                 per route
"""

import argparse
import asyncio
import json
import subprocess
import urllib.parse

CHUNK = 65536


class Abort(Exception):
    pass


class Conn:
    def __init__(self, cw):
        self.cw = cw
        self.sw = None
        self.cut = None  # (dir, bytes left)
        self.delay = 0.0
        self.held = False
        self.stall = None  # (dir, bytes left)
        self.gate = None  # set while stalled; /release opens it

    def abort(self):
        for w in (self.cw, self.sw):
            if w is not None:
                w.transport.abort()


class Route:
    def __init__(self, name, listen, host, port):
        self.name, self.listen, self.host, self.port = name, listen, host, port
        self.conns = set()
        self.rules = []
        self.refuse = False
        self.stats = {"connections": 0, "matched": 0, "refused": 0, "stalled": 0}

    def match(self, request_line, length):
        for r in self.rules:
            if r["match"] in request_line and length >= r["min_length"]:
                if r["count"] > 0:
                    r["count"] -= 1
                if r["count"] == 0:
                    self.rules.remove(r)
                self.stats["matched"] += 1
                return r
        return None

    def reset(self):
        self.rules = []
        self.refuse = False
        self.hold(False)
        self.release()

    def release(self):
        for c in self.conns:
            c.stall = None
            if c.gate:
                c.gate.set()

    def hold(self, on):
        for c in self.conns:
            c.held = on

    def drop(self):
        for c in list(self.conns):
            c.abort()


async def forward(route, conn, writer, data, direction):
    if conn.held:
        return  # black hole: dropped, the connection stays open
    if conn.delay:
        await asyncio.sleep(conn.delay)
    if conn.gate:
        await conn.gate.wait()
    if conn.stall and conn.stall[0] == direction:
        left = conn.stall[1]
        if len(data) >= left:
            writer.write(data[:left])
            await writer.drain()
            conn.stall = None
            conn.gate = asyncio.Event()
            route.stats["stalled"] += 1
            await conn.gate.wait()
            data = data[left:]
        else:
            conn.stall = (direction, left - len(data))
    if conn.cut and conn.cut[0] == direction:
        left = conn.cut[1]
        if len(data) >= left:
            writer.write(data[:left])
            try:
                await writer.drain()
            except ConnectionError:
                pass
            raise Abort()
        conn.cut = (direction, left - len(data))
    writer.write(data)
    await writer.drain()


async def pipe_down(route, conn, sr):
    while True:
        data = await sr.read(CHUNK)
        if not data:
            return
        await forward(route, conn, conn.cw, data, "down")


async def read_more(cr, buf):
    data = await cr.read(CHUNK)
    if not data:
        raise Abort()
    return buf + data


async def pipe_up(route, conn, cr):
    buf = b""
    while True:
        while b"\r\n\r\n" not in buf:
            buf = await read_more(cr, buf)
        head, buf = buf.split(b"\r\n\r\n", 1)
        head += b"\r\n\r\n"
        lines = head.decode("latin-1").split("\r\n")
        headers = {}
        for line in lines[1:]:
            if ":" in line:
                k, v = line.split(":", 1)
                headers[k.strip().lower()] = v.strip()
        length = int(headers.get("content-length", "0") or 0)
        raw = "upgrade" in headers.get("connection", "").lower() or "transfer-encoding" in headers
        rule = route.match(lines[0], length)
        if rule and rule["mode"] == "status":
            while len(buf) < length:
                buf = await read_more(cr, buf)
            extra = f"Retry-After: {rule['retry_after']}\r\n" if rule.get("retry_after") else ""
            conn.cw.write(
                f"HTTP/1.1 {rule['status']} Injected\r\nContent-Length: 0\r\n{extra}Connection: close\r\n\r\n".encode()
            )
            await conn.cw.drain()
            raise Abort()
        if rule and rule["mode"] == "cut":
            conn.cut = (rule["dir"], rule["after"])
        if rule and rule["mode"] == "delay":
            conn.delay = rule["ms"] / 1000
        if rule and rule["mode"] == "stall":
            conn.stall = (rule["dir"], rule["after"])
        await forward(route, conn, conn.sw, head, "up")
        if raw:
            if buf:
                await forward(route, conn, conn.sw, buf, "up")
            while True:
                data = await cr.read(CHUNK)
                if not data:
                    return
                await forward(route, conn, conn.sw, data, "up")
        while length > 0:
            if not buf:
                buf = await read_more(cr, buf)
            part, buf = buf[:length], buf[length:]
            length -= len(part)
            await forward(route, conn, conn.sw, part, "up")


async def handle(route, cr, cw):
    route.stats["connections"] += 1
    if route.refuse:
        route.stats["refused"] += 1
        cw.transport.abort()
        return
    conn = Conn(cw)
    route.conns.add(conn)
    try:
        try:
            sr, conn.sw = await asyncio.open_connection(route.host, route.port)
        except OSError:
            return
        tasks = [asyncio.create_task(pipe_up(route, conn, cr)), asyncio.create_task(pipe_down(route, conn, sr))]
        done, pending = await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
        for t in pending:
            t.cancel()
        for t in done:
            t.exception()  # consumed: Abort and connection errors end the connection
    except (Abort, ConnectionError, asyncio.IncompleteReadError):
        pass
    finally:
        route.conns.discard(conn)
        conn.abort()


def control_app(routes, restart_cmd):
    async def answer(cw, status, body):
        data = json.dumps(body).encode()
        cw.write(
            f"HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {len(data)}\r\nConnection: close\r\n\r\n".encode()
            + data
        )
        await cw.drain()
        cw.close()

    async def serve(cr, cw):
        try:
            head = await cr.readuntil(b"\r\n\r\n")
        except (asyncio.IncompleteReadError, asyncio.LimitOverrunError):
            cw.close()
            return
        method, target = head.decode("latin-1").split(" ")[:2]
        url = urllib.parse.urlsplit(target)
        q = {k: v[0] for k, v in urllib.parse.parse_qs(url.query).items()}
        route = routes.get(q.get("route", "server"))
        path = url.path
        try:
            if path == "/stats":
                return await answer(cw, 200, {n: {**r.stats, "open": len(r.conns), "rules": r.rules, "held": sum(c.held for c in r.conns)} for n, r in routes.items()})
            if path == "/reset":
                for r in routes.values():
                    r.reset()
                return await answer(cw, 200, {"ok": True})
            if path == "/restart":
                for r in routes.values():
                    r.drop()
                p = await asyncio.to_thread(subprocess.run, restart_cmd, shell=True, capture_output=True, text=True)
                return await answer(cw, 200 if p.returncode == 0 else 500, {"code": p.returncode, "err": p.stderr[-2000:]})
            if route is None:
                return await answer(cw, 404, {"error": "no such route"})
            if path == "/rule":
                rule = {
                    "mode": q["mode"],
                    "match": q.get("match", ""),
                    "count": int(q.get("count", "1")),
                    "status": int(q.get("status", "0")),
                    "retry_after": q.get("retry_after"),
                    "after": int(q.get("after", "0")),
                    "dir": q.get("dir", "down"),
                    "ms": int(q.get("ms", "0")),
                    "min_length": int(q.get("min_length", "0")),
                }
                route.rules.append(rule)
                if q.get("drop") == "1":
                    route.drop()  # new requests go on new connections
                return await answer(cw, 200, {"ok": True})
            if path == "/release":
                route.release()
                return await answer(cw, 200, {"ok": True})
            if path == "/hold":
                route.hold(q.get("on", "1") == "1")
                return await answer(cw, 200, {"ok": True})
            if path == "/refuse":
                route.refuse = q.get("on", "1") == "1"
                return await answer(cw, 200, {"ok": True})
            if path == "/drop":
                route.drop()
                return await answer(cw, 200, {"ok": True})
            return await answer(cw, 404, {"error": f"unknown {method} {path}"})
        except (KeyError, ValueError) as e:
            return await answer(cw, 400, {"error": str(e)})

    return serve


async def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--control", type=int, required=True)
    p.add_argument("--route", action="append", required=True, help="name:listen_port:host:port")
    p.add_argument("--restart-cmd", default="false")
    a = p.parse_args()
    routes = {}
    servers = []
    for spec in a.route:
        name, listen, host, port = spec.split(":")
        r = Route(name, int(listen), host, int(port))
        routes[name] = r
        servers.append(await asyncio.start_server(lambda cr, cw, r=r: handle(r, cr, cw), "127.0.0.1", r.listen))
    servers.append(await asyncio.start_server(control_app(routes, a.restart_cmd), "127.0.0.1", a.control))
    print(f"fault-proxy: control on {a.control}; " + ", ".join(f"{r.name} {r.listen} -> {r.host}:{r.port}" for r in routes.values()), flush=True)
    await asyncio.gather(*(s.serve_forever() for s in servers))


if __name__ == "__main__":
    asyncio.run(main())
