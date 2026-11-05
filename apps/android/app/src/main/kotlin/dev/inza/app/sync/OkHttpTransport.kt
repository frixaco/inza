package dev.inza.app.sync

import dev.inza.ffi.HttpReply
import dev.inza.ffi.HttpTransport
import okhttp3.MediaType.Companion.toMediaTypeOrNull
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import java.io.IOException
import java.util.concurrent.TimeUnit

/** One HTTP client for the whole app: thread-safe, with one connection pool. */
val SharedHttp: OkHttpClient = OkHttpClient.Builder()
    .connectTimeout(15, TimeUnit.SECONDS)
    .readTimeout(60, TimeUnit.SECONDS)
    .writeTimeout(60, TimeUnit.SECONDS)
    .build()

/**
 * The core's HTTP callback over OkHttp (crates/ffi `HttpTransport`).
 *
 * A server path (`/v1/…`) gets the base URL and the bearer token. An
 * absolute `http(s)://` URL is a presigned object-store URL (SYNC §10): it
 * is sent unchanged, without the token, and a `PUT` carries no
 * Content-Type, since the signature does not cover one. The core runs
 * media transfers on up to 6 threads at once; OkHttp is thread-safe, and
 * the only state here is the last server status, which server requests
 * (never concurrent) write.
 */
class OkHttpTransport(
    private val baseUrl: String,
    private val token: String?,
    private val client: OkHttpClient = SharedHttp,
) : HttpTransport {
    /** The HTTP status of the last server request that was not a success, such as 401 or 426. */
    @Volatile var lastFailedStatus: Int? = null
        private set

    /** The `Retry-After` of that request, in milliseconds. */
    @Volatile var lastRetryAfterMs: Long? = null
        private set

    /** True after a server request that got no answer at all (no network, the server down). */
    @Volatile var unreachable: Boolean = false
        private set

    override fun request(method: String, path: String, contentType: String?, range: String?, body: ByteArray): HttpReply {
        val absolute = path.startsWith("https://") || path.startsWith("http://")
        val request = try {
            val builder = Request.Builder().url(if (absolute) path else baseUrl + path)
            if (!absolute) token?.let { builder.header("Authorization", "Bearer $it") }
            range?.let { builder.header("Range", it) }
            when (method) {
                "GET" -> builder.get()
                "POST" -> builder.post(body.toRequestBody(contentType?.toMediaTypeOrNull()))
                "PUT" -> builder.put(body.toRequestBody(null))
                else -> return failure("unsupported method $method")
            }
            builder.build()
        } catch (e: IllegalArgumentException) {
            return failure(e.message ?: "invalid URL")
        }
        return try {
            client.newCall(request).execute().use { r ->
                val retryAfterMs = r.header("Retry-After")?.let(::retryAfterMs)
                if (!absolute && !r.isSuccessful) {
                    lastFailedStatus = r.code
                    lastRetryAfterMs = retryAfterMs
                }
                HttpReply(
                    status = r.code.toUShort(),
                    contentType = r.header("Content-Type").orEmpty(),
                    body = r.body?.bytes() ?: ByteArray(0),
                    retryAfterMs = retryAfterMs?.toULong(),
                    error = null,
                )
            }
        } catch (e: IOException) {
            if (!absolute) unreachable = true
            failure(e.message ?: e.javaClass.simpleName)
        }
    }

    private fun failure(message: String) = HttpReply(0u, "", ByteArray(0), null, message)
}

/**
 * `Retry-After` in whole seconds (RFC 9110 §10.2.3), as milliseconds; a
 * value too large for them saturates. Anything else (a date, a sign, a
 * fraction) is null: the backoff applies.
 */
internal fun retryAfterMs(header: String): Long? {
    val digits = header.trim()
    if (digits.isEmpty() || !digits.all { it in '0'..'9' }) return null
    val seconds = digits.toLongOrNull() ?: return Long.MAX_VALUE
    return if (seconds > Long.MAX_VALUE / 1000) Long.MAX_VALUE else seconds * 1000
}
