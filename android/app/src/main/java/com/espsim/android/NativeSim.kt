package com.espsim.android

import java.io.ByteArrayOutputStream
import java.net.HttpURLConnection
import java.net.URL
import java.nio.ByteBuffer

/**
 * Snapshot of hardware telemetry returned by the 1:1 ESP32-S3-Touch-AMOLED-1.75C physics engine.
 */
data class Telemetry(
    val avgFps: Float = 60f,
    val instantFps: Float = 60f,
    val frameTimeMs: Float = 16.67f,
    val cpuTimeMs: Float = 0f,
    val qspiDmaMs: Float = 0f,
    val dmaStallMs: Float = 0f,
    val teWaitMs: Float = 0f,
    val i2cMs: Float = 0f,
    val tearingEvents: Int = 0,
    val recentTearingEvents: Int = 0,
    val lastTearRow: Int = -1,
    val sramUsedKb: Float = 0f,
    val psramUsedKb: Float = 0f,
    val psramHitRatePct: Float = 100f,
    val powerMw: Float = 0f,
    val f64SoftfloatCycles: Long = 0L,
    val totalCycles: Long = 0L,
    val imuAx: Float = 0f,
    val imuAy: Float = 0f,
    val imuAz: Float = 1f,
    val imuPitchDeg: Float = 0f,
    val imuRollDeg: Float = 0f,
    val brightness: Int = 235,
    val frameIndex: Long = 0L,
    val imuGx: Float = 0f,
    val imuGy: Float = 0f,
    val imuGz: Float = 0f
) {
    companion object {
        const val RAW_LEN = 27

        fun fromRaw(raw: FloatArray): Telemetry {
            if (raw.size < RAW_LEN) return Telemetry()
            return Telemetry(
                avgFps = raw[0],
                instantFps = raw[1],
                frameTimeMs = raw[2],
                cpuTimeMs = raw[3],
                qspiDmaMs = raw[4],
                dmaStallMs = raw[5],
                teWaitMs = raw[6],
                i2cMs = raw[7],
                tearingEvents = raw[8].toInt(),
                recentTearingEvents = raw[9].toInt(),
                lastTearRow = raw[10].toInt(),
                sramUsedKb = raw[11],
                psramUsedKb = raw[12],
                psramHitRatePct = raw[13],
                powerMw = raw[14],
                f64SoftfloatCycles = raw[15].toLong(),
                totalCycles = raw[16].toLong(),
                imuAx = raw[17],
                imuAy = raw[18],
                imuAz = raw[19],
                imuPitchDeg = raw[20],
                imuRollDeg = raw[21],
                brightness = raw[22].toInt().coerceIn(0, 255),
                frameIndex = raw[23].toLong(),
                imuGx = raw[24],
                imuGy = raw[25],
                imuGz = raw[26]
            )
        }
    }
}

/**
 * JNI wrapper over `libespsim_android.so` (Rust `esp32s3-soc` + `esp32s3-wasm-vm`).
 */
class NativeSim(
    qspiMhz: Int = 80,
    wifi: Boolean = false,
    ble: Boolean = false,
    dualCore: Boolean = false,
    utcOffsetSec: Int = 0
) : AutoCloseable {

    private var handle: Long = nativeCreate(qspiMhz, wifi, ble, dualCore, utcOffsetSec)
    private val telemetryRaw = FloatArray(Telemetry.RAW_LEN)

    val isOpen: Boolean
        get() = handle != 0L

    @Synchronized
    fun loadWasm(bytes: ByteArray): String? {
        if (handle == 0L) return "Simulator not initialized"
        val err = nativeLoadWasm(handle, bytes)
        return err.ifEmpty { null }
    }

    @Synchronized
    fun loadNativeStarter() {
        if (handle != 0L) nativeLoadNativeStarter(handle)
    }

    @Synchronized
    fun reload(): String? {
        if (handle == 0L) return "Simulator not initialized"
        val err = nativeReload(handle)
        return err.ifEmpty { null }
    }

    /**
     * Advance the simulated ESP32-S3 by `dtSec`, copy the 466x466 RGBA framebuffer into
     * `pixelBuf` when a frame stepped, and return the frame count plus latest telemetry.
     */
    @Synchronized
    fun stepTick(
        dtSec: Float,
        realtimePacing: Boolean,
        pixelBuf: ByteBuffer
    ): Pair<Int, Telemetry> {
        if (handle == 0L) return -1 to Telemetry()
        val stepped = nativeStepTick(handle, dtSec, realtimePacing, pixelBuf, telemetryRaw)
        return stepped to Telemetry.fromRaw(telemetryRaw)
    }

    fun setTouch(
        count: Int,
        x0: Int = 0,
        y0: Int = 0,
        id0: Int = 0,
        x1: Int = 0,
        y1: Int = 0,
        id1: Int = 1
    ) {
        if (handle != 0L) nativeSetTouch(handle, count, x0, y0, id0, x1, y1, id1)
    }

    fun setButtons(bootPressed: Boolean, pwrPressed: Boolean) {
        if (handle != 0L) nativeSetButtons(handle, bootPressed, pwrPressed)
    }

    fun setExternalImu(
        axG: Float,
        ayG: Float,
        azG: Float,
        gxDps: Float,
        gyDps: Float,
        gzDps: Float,
        tempC: Float = 30.5f
    ) {
        if (handle != 0L) {
            nativeSetExternalImu(handle, axG, ayG, azG, gxDps, gyDps, gzDps, tempC)
        }
    }

    fun clearExternalImu() {
        if (handle != 0L) nativeClearExternalImu(handle)
    }

    fun applyVirtualImuDrag(dx: Float, dy: Float, dtSec: Float) {
        if (handle != 0L) nativeApplyVirtualImuDrag(handle, dx, dy, dtSec)
    }

    fun triggerShake() {
        if (handle != 0L) nativeTriggerShake(handle)
    }

    fun triggerWristRaise() {
        if (handle != 0L) nativeTriggerWristRaise(handle)
    }

    fun resetImuFlat() {
        if (handle != 0L) nativeResetImuFlat(handle)
    }

    fun setBattery(pct: Int, charging: Boolean, vbus: Boolean) {
        if (handle != 0L) nativeSetBattery(handle, pct, charging, vbus)
    }

    fun setUtcOffset(utcOffsetSec: Int) {
        if (handle != 0L) nativeSetUtcOffset(handle, utcOffsetSec)
    }

    fun setHardwareConfig(qspiMhz: Int, wifi: Boolean, ble: Boolean, dualCore: Boolean) {
        if (handle != 0L) nativeSetHardwareConfig(handle, qspiMhz, wifi, ble, dualCore)
    }

    fun injectBleRx(message: String) {
        if (handle != 0L) nativeInjectBleRx(handle, message)
    }

    fun getDebugLabel(): String = if (handle != 0L) nativeGetDebugLabel(handle) else ""

    fun getModeName(): String = if (handle != 0L) nativeGetModeName(handle) else ""

    fun getSerialLog(maxLines: Int = 80): String =
        if (handle != 0L) nativeGetSerialLog(handle, maxLines) else ""

    fun getLastError(): String = if (handle != 0L) nativeGetLastError(handle) else ""

    @Synchronized
    override fun close() {
        if (handle != 0L) {
            nativeDestroy(handle)
            handle = 0L
        }
    }

    companion object {
        const val DISPLAY_SIZE = 466
        const val PIXEL_BUFFER_BYTES = DISPLAY_SIZE * DISPLAY_SIZE * 4
        const val MAX_WASM_BYTES = 16 * 1024 * 1024

        init {
            System.loadLibrary("espsim_android")
        }

        /**
         * Invoked from Rust background worker thread when the guest OS performs a Wi-Fi
         * `BoardHal::http_get(url)` call. Returns `[status_hi, status_lo, body...]`, or `null`.
         * Enforces explicit `http`/`https` redirect validation (max 3 hops) and 32 KB body cap.
         */
        @JvmStatic
        fun hostHttpGet(urlStr: String): ByteArray? {
            var currentUrl = urlStr
            for (hop in 0..3) {
                var conn: HttpURLConnection? = null
                try {
                    val url = URL(currentUrl)
                    val proto = url.protocol.lowercase()
                    if (proto != "https" && proto != "http") return null
                    conn = (url.openConnection() as HttpURLConnection).apply {
                        requestMethod = "GET"
                        connectTimeout = 5000
                        readTimeout = 8000
                        instanceFollowRedirects = false
                        setRequestProperty("User-Agent", "espsim-android/0.1")
                    }
                    val code = conn.responseCode
                    if (code in 301..308 && code != 304 && hop < 3) {
                        val loc = conn.getHeaderField("Location") ?: return null
                        currentUrl = URL(url, loc).toString()
                        continue
                    }
                    val stream = if (code in 200..399) conn.inputStream else conn.errorStream
                    val out = ByteArrayOutputStream()
                    out.write((code ushr 8) and 0xFF)
                    out.write(code and 0xFF)
                    if (stream != null) {
                        stream.use { input ->
                            val buf = ByteArray(4096)
                            var total = 0
                            val maxBody = 32 * 1024
                            while (total < maxBody) {
                                val n = input.read(buf, 0, minOf(buf.size, maxBody - total))
                                if (n <= 0) break
                                out.write(buf, 0, n)
                                total += n
                            }
                        }
                    }
                    return out.toByteArray()
                } catch (_: Exception) {
                    return null
                } finally {
                    conn?.disconnect()
                }
            }
            return null
        }

        @JvmStatic
        private external fun nativeCreate(
            qspiMhz: Int,
            wifi: Boolean,
            ble: Boolean,
            dualCore: Boolean,
            utcOffsetSec: Int
        ): Long

        @JvmStatic
        private external fun nativeDestroy(handle: Long)

        @JvmStatic
        private external fun nativeLoadWasm(handle: Long, wasmBytes: ByteArray): String

        @JvmStatic
        private external fun nativeLoadNativeStarter(handle: Long)

        @JvmStatic
        private external fun nativeReload(handle: Long): String

        @JvmStatic
        private external fun nativeStepTick(
            handle: Long,
            dtSec: Float,
            realtimePacing: Boolean,
            pixelBuf: ByteBuffer,
            outTelemetry: FloatArray
        ): Int

        @JvmStatic
        private external fun nativeSetTouch(
            handle: Long,
            count: Int,
            x0: Int,
            y0: Int,
            id0: Int,
            x1: Int,
            y1: Int,
            id1: Int
        )

        @JvmStatic
        private external fun nativeSetButtons(
            handle: Long,
            bootPressed: Boolean,
            pwrPressed: Boolean
        )

        @JvmStatic
        private external fun nativeSetExternalImu(
            handle: Long,
            axG: Float,
            ayG: Float,
            azG: Float,
            gxDps: Float,
            gyDps: Float,
            gzDps: Float,
            tempC: Float
        )

        @JvmStatic
        private external fun nativeClearExternalImu(handle: Long)

        @JvmStatic
        private external fun nativeApplyVirtualImuDrag(
            handle: Long,
            dx: Float,
            dy: Float,
            dtSec: Float
        )

        @JvmStatic
        private external fun nativeTriggerShake(handle: Long)

        @JvmStatic
        private external fun nativeTriggerWristRaise(handle: Long)

        @JvmStatic
        private external fun nativeResetImuFlat(handle: Long)

        @JvmStatic
        private external fun nativeSetBattery(
            handle: Long,
            pct: Int,
            charging: Boolean,
            vbus: Boolean
        )

        @JvmStatic
        private external fun nativeSetUtcOffset(handle: Long, utcOffsetSec: Int)

        @JvmStatic
        private external fun nativeSetHardwareConfig(
            handle: Long,
            qspiMhz: Int,
            wifi: Boolean,
            ble: Boolean,
            dualCore: Boolean
        )

        @JvmStatic
        private external fun nativeInjectBleRx(handle: Long, message: String)

        @JvmStatic
        private external fun nativeGetDebugLabel(handle: Long): String

        @JvmStatic
        private external fun nativeGetModeName(handle: Long): String

        @JvmStatic
        private external fun nativeGetSerialLog(handle: Long, maxLines: Int): String

        @JvmStatic
        private external fun nativeGetLastError(handle: Long): String
    }
}
