package dev.inza.app.sync

/**
 * Whether a live-channel message answers a request (crates/server live.rs):
 * a `SyncResponse` is a CBOR map whose key 0 is an integer; a push (a bare
 * `SyncOk`) has the epoch, a byte string, at key 0. Null for a zstd frame
 * (SYNC §12, 256 bytes or more), which cannot be told apart without
 * decoding it. The same check as the web client's `liveReply`.
 */
fun isLiveReply(b: ByteArray): Boolean? {
    fun at(i: Int) = if (i < b.size) b[i].toInt() and 0xff else -1
    if (at(0) == 0x28 && at(1) == 0xb5 && at(2) == 0x2f && at(3) == 0xfd) return null
    // A map header (major type 5): the length is in the first byte up to 23,
    // else in the next 1, 2, 4 or 8 bytes; 0xbf is a map of unknown length.
    if (at(0) < 0 || at(0) shr 5 != 5) return null
    val info = at(0) and 0x1f
    val key = when {
        info < 24 || info == 31 -> 1
        info <= 27 -> 1 + (1 shl (info - 24))
        else -> return null
    }
    if (at(key) != 0x00 || at(key + 1) < 0) return null
    return at(key + 1) shr 5 == 0
}
