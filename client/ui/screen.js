/** The picture of one server: decodes on the graphics chip and draws right away. It outlives the place it's shown in. */
const HEAD = 13
/** Profile and level, read from the stream itself. */
function codecOf(d) {
  for (let i = 0; i + 7 < d.length; i++) {
    if (d[i] === 0 && d[i + 1] === 0 && d[i + 2] === 1 && (d[i + 3] & 31) === 7) return 'avc1.' + [d[i + 4], d[i + 5], d[i + 6]].map(b => b.toString(16).padStart(2, '0')).join('')
  }
  return null
}
export class Screen {
  constructor({ ack, needKey }) {
    this.canvas = document.createElement('canvas')
    this.canvas.tabIndex = -1
    this.ctx = this.canvas.getContext('2d', { alpha: false, desynchronized: true })
    this.ack = ack; this.needKey = needKey
    this.dec = null; this.kind = ''; this.waiting = true; this.asked = 0; this.shown = 0; this.late = null
    this.onfirst = null
  }
  feed(buf) {
    const v = new DataView(buf), seq = v.getUint32(0, true), key = v.getUint8(4) !== 0, w = v.getUint16(5, true), h = v.getUint16(7, true)
    const data = new Uint8Array(buf, HEAD)
    if (key) {
      const codec = codecOf(data), kind = `${codec} ${w} ${h}`
      if (codec && (!this.dec || this.dec.state !== 'configured' || kind !== this.kind)) this.start(codec, kind)
      if (codec) this.waiting = false
    }
    if (this.waiting || !this.dec || this.dec.state !== 'configured') {
      if (performance.now() - this.asked > 700) { this.asked = performance.now(); this.needKey() }
      return this.ack(seq)
    }
    try { this.dec.decode(new EncodedVideoChunk({ type: key ? 'key' : 'delta', timestamp: seq * 1000, data })) } catch { this.waiting = true }
    // Only answered once the decoder keeps up, so a slow laptop slows the server down.
    if (this.dec.decodeQueueSize <= 3) this.ack(seq); else this.late = seq
  }
  start(codec, kind) {
    this.stop()
    const dec = this.dec = new VideoDecoder({
      output: f => {
        const c = this.canvas
        if (c.width !== f.displayWidth || c.height !== f.displayHeight) { c.width = f.displayWidth; c.height = f.displayHeight; c.style.setProperty('--ar', c.width / c.height) }
        this.ctx.drawImage(f, 0, 0)
        f.close()
        if (!this.shown++) this.onfirst?.()
      },
      error: () => { if (this.dec === dec) { this.waiting = true; this.kind = '' } },
    })
    dec.ondequeue = () => { if (this.late !== null && dec.decodeQueueSize <= 1) { this.ack(this.late); this.late = null } }
    dec.configure({ codec, optimizeForLatency: true, colorSpace: { primaries: 'bt709', transfer: 'bt709', matrix: 'bt709', fullRange: false } })
    this.kind = kind
  }
  stop() { if (this.dec && this.dec.state !== 'closed') this.dec.close(); this.dec = null; this.waiting = true; this.late = null }
}
