// A TCP proxy with injected faults, for the Android fault tests
// (FaultTest, LiveTest). See README.md here for a whole run.
// node faultproxy.js  — listens (ports from the environment, these by default):
//   127.0.0.1:$API_PORT (18520) -> 127.0.0.1:$API_TARGET (18530): sync, live socket, media API
//   127.0.0.1:$S3_PORT (18522) -> 127.0.0.1:$S3_TARGET (18532): presigned GET/PUT
// Control (HTTP on 127.0.0.1:$CONTROL_PORT (18529), 10.0.2.2 from the emulator):
//   POST /mode?name=api&mode=pass
//   POST /mode?name=api&mode=cut&bytes=N[&dir=down|up|any][&path=/v1/...]  drop each connection after N bytes
//   POST /mode?name=api&mode=blackhole       existing + new connections: no data either way, sockets stay open
//   POST /mode?name=api&mode=refuse          new connections are reset at once
//   POST /mode?name=api&mode=mute[&path=..]  requests reach the server; its answers are dropped
//   POST /mode?name=api&mode=status&code=429&retry_after=5&count=3&path=/v1/sync
//   POST /drop?name=api                      close every open connection
//   GET  /stats
const net = require('net')
const http = require('http')

const env = (name, port) => Number(process.env[name] || port)
const routes = {
  api: { listen: env('API_PORT', 18520), target: env('API_TARGET', 18530) },
  s3: { listen: env('S3_PORT', 18522), target: env('S3_TARGET', 18532) },
}
const control = env('CONTROL_PORT', 18529)
for (const r of Object.values(routes)) {
  r.mode = { mode: 'pass' }
  r.conns = new Set()
  r.stats = { conns: 0, injected: 0, cut: 0, bytesDown: 0, bytesUp: 0, requests: [] }
}

function log(...a) { console.log(new Date().toISOString(), ...a) }

function requestLine(buf) {
  const s = buf.toString('latin1', 0, Math.min(buf.length, 2048))
  const line = s.split('\r\n')[0]
  const m = /^([A-Z]+) (\S+) HTTP/.exec(line)
  return m ? { method: m[1], path: m[2] } : null
}

function serve(name, r) {
  const server = net.createServer((client) => {
    r.stats.conns++
    const m = r.mode
    if (m.mode === 'refuse') { client.resetAndDestroy ? client.resetAndDestroy() : client.destroy(); return }
    const conn = { client, upstream: null, bytes: 0, dead: false }
    r.conns.add(conn)
    const kill = () => {
      if (conn.dead) return
      conn.dead = true
      r.conns.delete(conn)
      client.destroy()
      conn.upstream?.destroy()
    }
    client.on('error', kill)
    client.on('close', kill)
    let first = true
    client.on('data', (chunk) => {
      if (r.mode.mode === 'blackhole' || conn.answered) return // swallow
      if (first) {
        first = false
        const rl = requestLine(chunk)
        if (rl) r.stats.requests.push(`${rl.method} ${rl.path.slice(0, 80)}`)
        if (r.stats.requests.length > 200) r.stats.requests.shift()
        const mm = r.mode
        if (mm.mode === 'status' && rl && (!mm.path || rl.path.startsWith(mm.path)) && mm.count > 0) {
          mm.count--
          r.stats.injected++
          const extra = mm.retry_after ? `Retry-After: ${mm.retry_after}\r\n` : ''
          conn.answered = true
          client.end(`HTTP/1.1 ${mm.code} Injected\r\n${extra}Content-Length: 0\r\nConnection: close\r\n\r\n`)
          log(name, 'injected', mm.code, rl.path)
          if (mm.count === 0) r.mode = { mode: 'pass' }
          return
        }
        conn.watch = !r.mode.path || (rl && rl.path.startsWith(r.mode.path))
        conn.upstream = net.connect(r.target, '127.0.0.1')
        conn.upstream.on('error', kill)
        conn.upstream.on('close', kill)
        conn.upstream.on('data', (d) => {
          if (r.mode.mode === 'blackhole' || (r.mode.mode === 'mute' && conn.watch)) return
          r.stats.bytesDown += d.length
          if (count(conn, d.length, 'down')) return
          client.write(d)
        })
      }
      if (!conn.upstream) return
      r.stats.bytesUp += chunk.length
      if (count(conn, chunk.length, 'up')) return
      conn.upstream.write(chunk)
    })
    function count(conn, n, dir) {
      const mm = r.mode
      if (mm.mode !== 'cut' || !conn.watch) return false
      if (mm.dir && mm.dir !== 'any' && mm.dir !== dir) return false
      conn.bytes += n
      if (conn.bytes >= mm.bytes) {
        r.stats.cut++
        log(name, 'cut after', conn.bytes, dir)
        kill()
        return true
      }
      return false
    }
  })
  server.listen(r.listen, '127.0.0.1', () => log(name, 'listening', r.listen, '->', r.target))
}

for (const [name, r] of Object.entries(routes)) serve(name, r)

const marks = {}
http.createServer((req, res) => {
  const u = new URL(req.url, 'http://x')
  if (u.pathname === '/mark') { // rendezvous for tests on two emulators
    const k = u.searchParams.get('k'), v = u.searchParams.get('v')
    if (v !== null) marks[k] = v
    if (u.searchParams.has('clear')) for (const key of Object.keys(marks)) delete marks[key]
    res.writeHead(200, { 'content-type': 'text/plain' })
    return res.end(k ? (marks[k] ?? '') : JSON.stringify(marks))
  }
  const name = u.searchParams.get('name') || 'api'
  const r = routes[name]
  const send = (code, body) => { res.writeHead(code, { 'content-type': 'application/json' }); res.end(JSON.stringify(body)) }
  if (u.pathname === '/stats') return send(200, Object.fromEntries(Object.entries(routes).map(([k, v]) => [k, { mode: v.mode, open: v.conns.size, ...v.stats }])))
  if (!r) return send(404, { error: 'no route ' + name })
  if (u.pathname === '/drop') {
    const n = r.conns.size
    for (const c of [...r.conns]) { c.client.destroy(); c.upstream?.destroy(); r.conns.delete(c) }
    log(name, 'dropped', n)
    return send(200, { dropped: n })
  }
  if (u.pathname === '/mode') {
    const p = Object.fromEntries(u.searchParams)
    const mode = { mode: p.mode || 'pass' }
    if (p.bytes) mode.bytes = +p.bytes
    if (p.dir) mode.dir = p.dir
    if (p.path) mode.path = p.path
    if (p.code) mode.code = +p.code
    if (p.retry_after) mode.retry_after = p.retry_after
    mode.count = p.count ? +p.count : 1_000_000
    r.mode = mode
    // New faults apply to new connections: close kept-alive ones (not for blackhole, which freezes them).
    if (mode.mode === 'status' || mode.mode === 'cut' || mode.mode === 'refuse' || mode.mode === 'mute') {
      for (const c of [...r.conns]) { c.client.destroy(); c.upstream?.destroy(); r.conns.delete(c) }
    }
    log(name, 'mode', JSON.stringify(mode))
    return send(200, mode)
  }
  send(404, { error: 'unknown' })
}).listen(control, '127.0.0.1', () => log('control on', control))
