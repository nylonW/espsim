package com.espsim.android

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.hardware.Sensor
import android.hardware.SensorEvent
import android.hardware.SensorEventListener
import android.hardware.SensorManager
import android.net.Uri
import android.os.BatteryManager
import android.os.Bundle
import android.text.TextUtils
import android.util.TypedValue
import android.view.Choreographer
import android.view.Gravity
import android.view.KeyEvent
import android.view.Surface
import android.view.View
import android.view.WindowManager
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.HorizontalScrollView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.InputStream
import java.nio.ByteBuffer
import java.util.Locale
import java.util.TimeZone
import java.util.concurrent.Executors

class MainActivity : AppCompatActivity(), SensorEventListener, Choreographer.FrameCallback {

    private companion object {
        const val GRAVITY_MS2 = 9.80665f
        const val RAD_TO_DEG = 57.2957795f
        const val COL_BG = 0xFF000000.toInt()
        const val COL_SURFACE = 0xFF10151E.toInt()
        const val COL_CARD = 0xFF171E2B.toInt()
        const val COL_BTN = 0xFF212B3C.toInt()
        const val COL_BTN_ON = 0xFF23477B.toInt()
        const val COL_STROKE = 0xFF2C364A.toInt()
        const val COL_TXT_1 = 0xFFF3F7FF.toInt()
        const val COL_TXT_2 = 0xFF98A6BE.toInt()
        const val COL_BLUE = 0xFF4F8BFF.toInt()
        const val COL_MINT = 0xFF34D399.toInt()
        const val COL_AMBER = 0xFFFBBF24.toInt()
        const val COL_CORAL = 0xFFFB7185.toInt()
        const val COL_CYAN = 0xFF38BDF8.toInt()
    }

    private enum class PanelTab { IMU, HW, PERF, OS }

    private var sim: NativeSim? = null
    private val pixelBuffer: ByteBuffer = ByteBuffer.allocateDirect(NativeSim.PIXEL_BUFFER_BYTES)
    private val loadExecutor = Executors.newSingleThreadExecutor()
    @Volatile
    private var loadingWasm = false

    private lateinit var sensorManager: SensorManager
    private var accelSensor: Sensor? = null
    private var gyroSensor: Sensor? = null
    private var hasHardwareAccel = false

    // Latest raw Android hardware sensor values (converted to QMI8658 units: g and deg/s)
    private var liveAxG = 0f
    private var liveAyG = 0f
    private var liveAzG = 1f
    private var liveGxDps = 0f
    private var liveGyDps = 0f
    private var liveGzDps = 0f
    private var phoneTempC = 30.5f

    // Simulator state & hardware knobs
    private var usePhoneImu = true
    private var paused = false
    private var realtimePacing = true
    private var qspiMhz = 80
    private var wifiEnabled = false
    private var bleEnabled = false
    private var dualCoreEnabled = false
    private var showTearOverlay = true
    private var panelExpanded = true
    private var activeTab = PanelTab.IMU
    private var loadedOsName = "Native Starter"

    private var lastFrameNanos = 0L
    private var lastHudUpdateMs = 0L
    private var frameLoopActive = false
    private var hwBootPressed = false
    private var hwPwrPressed = false
    private var touchBootPressed = false
    private var touchPwrPressed = false

    // UI references
    private lateinit var watchView: WatchSurfaceView
    private lateinit var titleText: TextView
    private lateinit var fpsBadge: TextView
    private lateinit var tearBadge: TextView
    private lateinit var sramBadge: TextView
    private lateinit var pauseBtn: TextView
    private lateinit var panelToggleBtn: TextView
    private lateinit var panelBody: LinearLayout
    private lateinit var tabBar: LinearLayout
    private lateinit var tabButtons: Map<PanelTab, TextView>
    private lateinit var tabContainers: Map<PanelTab, View>

    // IMU tab widgets
    private lateinit var tiltPad: VirtualTiltPadView
    private lateinit var phoneImuBtn: TextView
    private lateinit var imuReadoutText: TextView

    // HW tab widgets
    private lateinit var qspiBtn: TextView
    private lateinit var wifiBtn: TextView
    private lateinit var bleBtn: TextView
    private lateinit var dualCoreBtn: TextView
    private lateinit var pacingBtn: TextView
    private lateinit var tearOverlayBtn: TextView
    private lateinit var bleInput: EditText

    // PERF tab widgets
    private lateinit var frametimeGraph: FrametimeGraphView
    private lateinit var perfMetricsText: TextView
    private lateinit var perfWarningText: TextView

    // OS / LOG tab widgets
    private lateinit var osStatusText: TextView
    private lateinit var serialLogText: TextView
    private lateinit var serialScroll: ScrollView

    private var batteryReceiverRegistered = false
    private val batteryReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            if (intent == null) return
            val level = intent.getIntExtra(BatteryManager.EXTRA_LEVEL, 86)
            val scale = intent.getIntExtra(BatteryManager.EXTRA_SCALE, 100).coerceAtLeast(1)
            val pct = ((level * 100f) / scale).toInt().coerceIn(0, 100)
            val status = intent.getIntExtra(BatteryManager.EXTRA_STATUS, -1)
            val plugged = intent.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0)
            val charging = status == BatteryManager.BATTERY_STATUS_CHARGING ||
                status == BatteryManager.BATTERY_STATUS_FULL
            val tempTenths = intent.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, 305)
            phoneTempC = tempTenths / 10f
            sim?.setBattery(pct, charging, plugged != 0)
        }
    }

    private val openWasmLauncher = registerForActivityResult(
        ActivityResultContracts.OpenDocument()
    ) { uri: Uri? ->
        if (uri != null) {
            loadWasmFromUri(uri)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        WindowCompat.setDecorFitsSystemWindows(window, false)
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)

        sensorManager = getSystemService(Context.SENSOR_SERVICE) as SensorManager
        accelSensor = sensorManager.getDefaultSensor(Sensor.TYPE_ACCELEROMETER)
        gyroSensor = sensorManager.getDefaultSensor(Sensor.TYPE_GYROSCOPE)
        hasHardwareAccel = accelSensor != null
        usePhoneImu = hasHardwareAccel

        val tzOffsetSec = TimeZone.getDefault().getOffset(System.currentTimeMillis()) / 1000
        sim = NativeSim(
            qspiMhz = qspiMhz,
            wifi = wifiEnabled,
            ble = bleEnabled,
            dualCore = dualCoreEnabled,
            utcOffsetSec = tzOffsetSec
        )

        setContentView(buildRootView())
        loadInitialOs(intent)
        refreshButtonStyles()
        stepAndRenderOnce()
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        if (!tryLoadFromIntent(intent)) {
            val externalFile = File(getExternalFilesDir(null), "os.wasm")
            if (externalFile.exists()) {
                loadWasmFromFile(externalFile)
            }
        }
    }

    override fun onResume() {
        super.onResume()
        val tzOffsetSec = TimeZone.getDefault().getOffset(System.currentTimeMillis()) / 1000
        sim?.setUtcOffset(tzOffsetSec)
        registerSensorsIfNeeded()
        if (!batteryReceiverRegistered) {
            registerReceiver(batteryReceiver, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
            batteryReceiverRegistered = true
        }
        startFrameLoop()
    }

    override fun onPause() {
        super.onPause()
        stopFrameLoop()
        clearLatchedInputs()
        sensorManager.unregisterListener(this)
        if (batteryReceiverRegistered) {
            unregisterReceiver(batteryReceiver)
            batteryReceiverRegistered = false
        }
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (!hasFocus) {
            clearLatchedInputs()
        }
    }

    override fun onDestroy() {
        super.onDestroy()
        stopFrameLoop()
        loadExecutor.shutdownNow()
        sim?.close()
        sim = null
    }

    private fun clearLatchedInputs() {
        hwBootPressed = false
        hwPwrPressed = false
        touchBootPressed = false
        touchPwrPressed = false
        if (::watchView.isInitialized) {
            watchView.clearActiveInputs()
        }
        sim?.setTouch(0)
        sim?.setButtons(bootPressed = false, pwrPressed = false)
    }

    override fun onKeyDown(keyCode: Int, event: KeyEvent?): Boolean {
        return when (keyCode) {
            KeyEvent.KEYCODE_VOLUME_DOWN -> {
                if (!hwBootPressed) {
                    hwBootPressed = true
                    syncButtons()
                }
                true
            }
            KeyEvent.KEYCODE_VOLUME_UP -> {
                if (!hwPwrPressed) {
                    hwPwrPressed = true
                    syncButtons()
                }
                true
            }
            else -> super.onKeyDown(keyCode, event)
        }
    }

    override fun onKeyUp(keyCode: Int, event: KeyEvent?): Boolean {
        return when (keyCode) {
            KeyEvent.KEYCODE_VOLUME_DOWN -> {
                hwBootPressed = false
                syncButtons()
                true
            }
            KeyEvent.KEYCODE_VOLUME_UP -> {
                hwPwrPressed = false
                syncButtons()
                true
            }
            else -> super.onKeyUp(keyCode, event)
        }
    }

    private fun syncButtons() {
        sim?.setButtons(
            bootPressed = touchBootPressed || hwBootPressed,
            pwrPressed = touchPwrPressed || hwPwrPressed
        )
    }

    private fun registerSensorsIfNeeded() {
        sensorManager.unregisterListener(this)
        if (!usePhoneImu) {
            sim?.clearExternalImu()
            return
        }
        accelSensor?.let {
            sensorManager.registerListener(this, it, SensorManager.SENSOR_DELAY_GAME)
        }
        gyroSensor?.let {
            sensorManager.registerListener(this, it, SensorManager.SENSOR_DELAY_GAME)
        }
    }

    @Suppress("DEPRECATION")
    private fun currentDisplayRotation(): Int {
        return if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.R) {
            display?.rotation ?: Surface.ROTATION_0
        } else {
            windowManager.defaultDisplay?.rotation ?: Surface.ROTATION_0
        }
    }

    private fun remapSensorToDisplay(rawX: Float, rawY: Float): Pair<Float, Float> {
        return when (currentDisplayRotation()) {
            Surface.ROTATION_90 -> -rawY to rawX
            Surface.ROTATION_180 -> -rawX to -rawY
            Surface.ROTATION_270 -> rawY to -rawX
            else -> rawX to rawY
        }
    }

    override fun onSensorChanged(event: SensorEvent) {
        if (!usePhoneImu) return
        when (event.sensor.type) {
            Sensor.TYPE_ACCELEROMETER -> {
                val (rx, ry) = remapSensorToDisplay(event.values[0], event.values[1])
                liveAxG = rx / GRAVITY_MS2
                liveAyG = ry / GRAVITY_MS2
                liveAzG = event.values[2] / GRAVITY_MS2
            }
            Sensor.TYPE_GYROSCOPE -> {
                val (rx, ry) = remapSensorToDisplay(event.values[0], event.values[1])
                liveGxDps = rx * RAD_TO_DEG
                liveGyDps = ry * RAD_TO_DEG
                liveGzDps = event.values[2] * RAD_TO_DEG
            }
        }
        sim?.setExternalImu(liveAxG, liveAyG, liveAzG, liveGxDps, liveGyDps, liveGzDps, phoneTempC)
    }

    override fun onAccuracyChanged(sensor: Sensor?, accuracy: Int) = Unit

    private fun startFrameLoop() {
        if (!frameLoopActive) {
            frameLoopActive = true
            lastFrameNanos = 0L
            Choreographer.getInstance().postFrameCallback(this)
        }
    }

    private fun stopFrameLoop() {
        frameLoopActive = false
        Choreographer.getInstance().removeFrameCallback(this)
    }

    override fun doFrame(frameTimeNanos: Long) {
        if (!frameLoopActive) return
        val dtSec = if (lastFrameNanos == 0L) {
            1f / 60f
        } else {
            ((frameTimeNanos - lastFrameNanos) / 1_000_000_000f).coerceIn(0.001f, 0.05f)
        }
        lastFrameNanos = frameTimeNanos

        if (!paused && !loadingWasm) {
            val engine = sim
            if (engine != null) {
                val (stepped, telemetry) = engine.stepTick(dtSec, realtimePacing, pixelBuffer)
                if (stepped < 0) {
                    paused = true
                    pauseBtn.text = "Play"
                    refreshButtonStyles()
                    val err = engine.getLastError().ifBlank { "Guest WASM execution trapped" }
                    toast("Sim paused: $err")
                } else {
                    if (stepped > 0) {
                        watchView.updateFramebuffer(pixelBuffer, telemetry.lastTearRow)
                        frametimeGraph.pushSample(telemetry.frameTimeMs)
                    }
                    val nowMs = System.currentTimeMillis()
                    if (nowMs - lastHudUpdateMs >= 65L) {
                        lastHudUpdateMs = nowMs
                        updateHud(telemetry, engine)
                    }
                }
            }
        }

        Choreographer.getInstance().postFrameCallback(this)
    }

    private fun stepAndRenderOnce() {
        val engine = sim ?: return
        val (stepped, telemetry) = engine.stepTick(1f / 60f, false, pixelBuffer)
        if (stepped > 0) {
            watchView.updateFramebuffer(pixelBuffer, telemetry.lastTearRow)
            frametimeGraph.pushSample(telemetry.frameTimeMs)
        }
        updateHud(telemetry, engine)
    }

    private fun updateHud(t: Telemetry, engine: NativeSim) {
        val label = engine.getDebugLabel().ifBlank { loadedOsName }
        titleText.text = label

        val fpsColor = when {
            t.avgFps >= 58f -> COL_MINT
            t.avgFps >= 29f -> COL_AMBER
            else -> COL_CORAL
        }
        fpsBadge.text = String.format(Locale.US, "%.1f FPS", t.avgFps)
        fpsBadge.setTextColor(fpsColor)

        tearBadge.text = if (t.recentTearingEvents > 0) "${t.recentTearingEvents} TEAR" else "0 TEAR"
        tearBadge.setTextColor(if (t.recentTearingEvents > 0) COL_CORAL else COL_MINT)

        sramBadge.text = String.format(Locale.US, "%.0f/512K", t.sramUsedKb)
        sramBadge.setTextColor(if (t.sramUsedKb > 460f) COL_CORAL else COL_TXT_2)

        if (!panelExpanded) return

        when (activeTab) {
            PanelTab.IMU -> {
                tiltPad.setGravity(t.imuAx, t.imuAy)
                val srcLabel = if (usePhoneImu) "LIVE PHONE SENSOR" else "VIRTUAL 3D RIG"
                imuReadoutText.text = String.format(
                    Locale.US,
                    "%s\nAcc:  X %+.2fg  Y %+.2fg  Z %+.2fg\nTilt: Pitch %+.1f°   Roll %+.1f°\nGyro: X %+.0f  Y %+.0f  Z %+.0f °/s",
                    srcLabel,
                    t.imuAx, t.imuAy, t.imuAz,
                    t.imuPitchDeg, t.imuRollDeg,
                    t.imuGx, t.imuGy, t.imuGz
                )
            }
            PanelTab.PERF -> {
                perfMetricsText.text = String.format(
                    Locale.US,
                    "Frame %.2f ms  |  CPU %.2f ms  |  DMA %.2f ms\nTE Wait %.2f ms  |  Stall %.2f ms  |  I2C %.2f ms\nSRAM %.1f / 512 KB  |  PSRAM %.0f KB (%.1f%% hit)\nPower %.0f mW  |  Cycles %.2fM  |  QSPI %d MHz",
                    t.frameTimeMs, t.cpuTimeMs, t.qspiDmaMs,
                    t.teWaitMs, t.dmaStallMs, t.i2cMs,
                    t.sramUsedKb, t.psramUsedKb, t.psramHitRatePct,
                    t.powerMw, t.totalCycles / 1_000_000f, qspiMhz
                )
                if (t.f64SoftfloatCycles > 0L) {
                    perfWarningText.visibility = View.VISIBLE
                    perfWarningText.text = String.format(
                        Locale.US,
                        "WARNING: %d software f64 cycles/frame (ESP32-S3 has f32 FPU only!)",
                        t.f64SoftfloatCycles
                    )
                } else {
                    perfWarningText.visibility = View.GONE
                }
            }
            PanelTab.OS -> {
                osStatusText.text = "Loaded: $loadedOsName\nMode: ${engine.getModeName()}"
                val logStr = engine.getSerialLog(50).ifBlank { "[UART0] Waiting for OS log output..." }
                if (serialLogText.text.toString() != logStr) {
                    serialLogText.text = logStr
                    serialScroll.post { serialScroll.fullScroll(View.FOCUS_DOWN) }
                }
            }
            PanelTab.HW -> Unit
        }
    }

    // ── OS / WASM Loading ───────────────────────────────────────────────────────────────────────

    private fun loadInitialOs(intent: Intent?) {
        if (tryLoadFromIntent(intent)) return

        // Check ADB-pushed override in app external files dir
        val externalOverride = File(getExternalFilesDir(null), "os.wasm")
        if (externalOverride.exists() && loadWasmFromFile(externalOverride)) return

        // Prefer bundled AmideOS if packaged, otherwise bundled os_starter.wasm
        val bundled = listBundledWasmAssets()
        val preferred = bundled.firstOrNull { it.contains("amide", ignoreCase = true) }
            ?: bundled.firstOrNull()
        if (preferred != null && loadWasmFromAsset(preferred)) return

        loadedOsName = "Native Starter OS"
        sim?.loadNativeStarter()
    }

    private fun isAllowedAppOwnedFile(file: File): Boolean {
        return try {
            val canonical = file.canonicalFile
            val allowedRoots = listOfNotNull(getExternalFilesDir(null)?.canonicalFile, filesDir.canonicalFile)
            allowedRoots.any { root ->
                canonical.path == root.path || canonical.path.startsWith(root.path + File.separator)
            }
        } catch (_: Exception) {
            false
        }
    }

    private fun readBoundedStream(input: InputStream, maxBytes: Int): ByteArray? {
        val out = ByteArrayOutputStream()
        val buf = ByteArray(16 * 1024)
        var total = 0
        while (true) {
            val n = input.read(buf)
            if (n <= 0) break
            total += n
            if (total > maxBytes) return null
            out.write(buf, 0, n)
        }
        return out.toByteArray()
    }

    private fun tryLoadFromIntent(intent: Intent?): Boolean {
        if (intent == null) return false
        val pathExtra = intent.getStringExtra("wasm")
        if (!pathExtra.isNullOrBlank()) {
            val candidate = File(pathExtra).let { f ->
                if (f.isAbsolute) f else File(getExternalFilesDir(null), pathExtra)
            }
            if (!isAllowedAppOwnedFile(candidate)) {
                toast("Blocked path outside app files directory")
                return false
            }
            if (candidate.exists()) {
                return loadWasmFromFile(candidate)
            } else {
                toast("WASM file not found: ${candidate.name}")
            }
        }
        val dataUri = intent.data
        if (dataUri != null) {
            return loadWasmFromUri(dataUri)
        }
        return false
    }

    private fun listBundledWasmAssets(): List<String> {
        return try {
            assets.list("os")?.filter { it.endsWith(".wasm") }?.sorted() ?: emptyList()
        } catch (_: Exception) {
            emptyList()
        }
    }

    private fun loadWasmFromAsset(fileName: String): Boolean {
        return try {
            val bytes = assets.open("os/$fileName").use {
                readBoundedStream(it, NativeSim.MAX_WASM_BYTES)
            } ?: run {
                toast("Asset exceeds 16 MiB limit")
                return false
            }
            loadWasmBytesAsync(bytes, fileName)
            true
        } catch (e: Exception) {
            toast("Asset load failed: ${e.message}")
            false
        }
    }

    private fun loadWasmFromFile(file: File): Boolean {
        if (file.length() > NativeSim.MAX_WASM_BYTES) {
            toast("WASM file exceeds 16 MiB limit")
            return false
        }
        return try {
            val bytes = file.inputStream().use {
                readBoundedStream(it, NativeSim.MAX_WASM_BYTES)
            } ?: return false
            loadWasmBytesAsync(bytes, file.name)
            true
        } catch (e: Exception) {
            toast("File load failed: ${e.message}")
            false
        }
    }

    private fun loadWasmFromUri(uri: Uri): Boolean {
        val displayName = uri.lastPathSegment?.substringAfterLast('/') ?: "custom.wasm"
        loadingWasm = true
        titleText.text = "Loading $displayName..."
        loadExecutor.execute {
            val bytes = try {
                contentResolver.openInputStream(uri)?.use {
                    readBoundedStream(it, NativeSim.MAX_WASM_BYTES)
                }
            } catch (_: Exception) {
                null
            }
            if (bytes == null) {
                runOnUiThread {
                    loadingWasm = false
                    toast("Failed to read WASM (or file > 16 MiB)")
                }
                return@execute
            }
            compileAndActivateOnWorker(bytes, displayName)
        }
        return true
    }

    private fun loadWasmBytesAsync(bytes: ByteArray, displayName: String) {
        loadingWasm = true
        titleText.text = "Compiling $displayName..."
        loadExecutor.execute {
            compileAndActivateOnWorker(bytes, displayName)
        }
    }

    private fun compileAndActivateOnWorker(bytes: ByteArray, displayName: String) {
        val err = sim?.loadWasm(bytes)
        runOnUiThread {
            loadingWasm = false
            if (err == null) {
                loadedOsName = displayName
                paused = false
                pauseBtn.text = "Pause"
                refreshButtonStyles()
                toast("Loaded $displayName (${bytes.size / 1024} KB)")
                stepAndRenderOnce()
            } else {
                toast("WASM error: $err")
            }
        }
    }

    // ── Programmatic Dark OLED UI Construction ──────────────────────────────────────────────────

    private fun dp(v: Int): Int = TypedValue.applyDimension(
        TypedValue.COMPLEX_UNIT_DIP,
        v.toFloat(),
        resources.displayMetrics
    ).toInt()

    private fun roundedBg(fill: Int, radiusDp: Int, strokeColor: Int = COL_STROKE, strokeDp: Int = 1): GradientDrawable {
        return GradientDrawable().apply {
            setColor(fill)
            cornerRadius = dp(radiusDp).toFloat()
            if (strokeDp > 0) setStroke(dp(strokeDp), strokeColor)
        }
    }

    private fun makePill(text: String, textColor: Int = COL_TXT_1, bg: Int = COL_CARD): TextView {
        return TextView(this).apply {
            this.text = text
            setTextColor(textColor)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 11.5f)
            typeface = Typeface.MONOSPACE
            setPadding(dp(9), dp(4), dp(9), dp(4))
            background = roundedBg(bg, 12)
        }
    }

    private fun makeActionButton(label: String, onClick: () -> Unit): TextView {
        return TextView(this).apply {
            text = label
            setTextColor(COL_TXT_1)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
            typeface = Typeface.create(Typeface.SANS_SERIF, Typeface.BOLD)
            gravity = Gravity.CENTER
            setPadding(dp(12), dp(9), dp(12), dp(9))
            background = roundedBg(COL_BTN, 10)
            setOnClickListener { onClick() }
        }
    }

    private fun buildRootView(): View {
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(COL_BG)
            layoutParams = FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT
            )
        }

        ViewCompat.setOnApplyWindowInsetsListener(root) { v, insets ->
            val sys = insets.getInsets(WindowInsetsCompat.Type.systemBars())
            v.setPadding(sys.left, sys.top + dp(4), sys.right, sys.bottom + dp(6))
            insets
        }

        // 1. Compact top telemetry header
        val header = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(14), dp(4), dp(14), dp(4))
        }

        val topRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }

        titleText = TextView(this).apply {
            text = "espsim · Waveshare 1.75C"
            setTextColor(COL_TXT_1)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 14.5f)
            typeface = Typeface.create(Typeface.SANS_SERIF, Typeface.BOLD)
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
        }
        topRow.addView(titleText)

        pauseBtn = makeActionButton("Pause") {
            paused = !paused
            pauseBtn.text = if (paused) "Play" else "Pause"
            refreshButtonStyles()
        }.apply {
            setPadding(dp(10), dp(5), dp(10), dp(5))
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { marginStart = dp(6) }
        }
        topRow.addView(pauseBtn)

        val reloadBtn = makeActionButton("Reload") {
            val err = sim?.reload()
            if (err != null) toast("Reload failed: $err") else stepAndRenderOnce()
        }.apply {
            setPadding(dp(10), dp(5), dp(10), dp(5))
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { marginStart = dp(6) }
        }
        topRow.addView(reloadBtn)

        header.addView(topRow)

        val kpiRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { topMargin = dp(6) }
        }
        fpsBadge = makePill("60.0 FPS", COL_MINT)
        tearBadge = makePill("0 TEAR", COL_MINT).apply {
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { marginStart = dp(6) }
        }
        sramBadge = makePill("200/512K", COL_TXT_2).apply {
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { marginStart = dp(6) }
        }
        val spacer = View(this).apply {
            layoutParams = LinearLayout.LayoutParams(0, 1, 1f)
        }
        panelToggleBtn = makePill("Panel v", COL_CYAN).apply {
            setOnClickListener {
                panelExpanded = !panelExpanded
                panelBody.visibility = if (panelExpanded) View.VISIBLE else View.GONE
                tabBar.visibility = if (panelExpanded) View.VISIBLE else View.GONE
                text = if (panelExpanded) "Panel v" else "Panel ^"
            }
        }
        kpiRow.addView(fpsBadge)
        kpiRow.addView(tearBadge)
        kpiRow.addView(sramBadge)
        kpiRow.addView(spacer)
        kpiRow.addView(panelToggleBtn)
        header.addView(kpiRow)

        root.addView(header)

        // 2. Center 466x466 Circular AMOLED Watch Hero
        watchView = WatchSurfaceView(this).apply {
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                0,
                1f
            )
            listener = object : WatchSurfaceView.Listener {
                override fun onWatchTouch(
                    count: Int,
                    x0: Int,
                    y0: Int,
                    id0: Int,
                    x1: Int,
                    y1: Int,
                    id1: Int
                ) {
                    sim?.setTouch(count, x0, y0, id0, x1, y1, id1)
                }

                override fun onSideButtonsChanged(bootPressed: Boolean, pwrPressed: Boolean) {
                    touchBootPressed = bootPressed
                    touchPwrPressed = pwrPressed
                    syncButtons()
                }
            }
        }
        root.addView(watchView)

        // 3. Docked Bottom Inspector Card (IMU / HW / PERF / OS & LOG)
        val dock = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = roundedBg(COL_SURFACE, 18)
            setPadding(dp(12), dp(8), dp(12), dp(10))
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply {
                marginStart = dp(10)
                marginEnd = dp(10)
                topMargin = dp(4)
            }
        }

        tabBar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            )
        }

        val tabMap = linkedMapOf<PanelTab, TextView>()
        for (tab in PanelTab.entries) {
            val label = when (tab) {
                PanelTab.IMU -> "IMU / Sensors"
                PanelTab.HW -> "Hardware"
                PanelTab.PERF -> "Perf"
                PanelTab.OS -> "OS & Log"
            }
            val btn = makeActionButton(label) {
                activeTab = tab
                refreshTabVisibility()
            }.apply {
                setPadding(dp(6), dp(7), dp(6), dp(7))
                layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply {
                    marginEnd = if (tab != PanelTab.OS) dp(6) else 0
                }
            }
            tabMap[tab] = btn
            tabBar.addView(btn)
        }
        tabButtons = tabMap
        dock.addView(tabBar)

        panelBody = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { topMargin = dp(10) }
        }

        val imuView = buildImuTab()
        val hwView = buildHwTab()
        val perfView = buildPerfTab()
        val osView = buildOsTab()

        tabContainers = mapOf(
            PanelTab.IMU to imuView,
            PanelTab.HW to hwView,
            PanelTab.PERF to perfView,
            PanelTab.OS to osView
        )
        tabContainers.values.forEach { panelBody.addView(it) }
        dock.addView(panelBody)

        root.addView(dock)
        refreshTabVisibility()
        return root
    }

    private fun buildImuTab(): View {
        val box = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
        }

        val top = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }

        tiltPad = VirtualTiltPadView(this).apply {
            layoutParams = LinearLayout.LayoutParams(dp(86), dp(86))
            onDragTilt = { dx, dy, dt ->
                if (usePhoneImu) {
                    usePhoneImu = false
                    registerSensorsIfNeeded()
                    refreshButtonStyles()
                }
                sim?.applyVirtualImuDrag(dx, dy, dt)
            }
        }
        top.addView(tiltPad)

        imuReadoutText = TextView(this).apply {
            text = "LIVE PHONE SENSOR\nAcc:  X +0.00g  Y +0.00g  Z +1.00g\nTilt: Pitch +0.0°   Roll +0.0°\nGyro: X +0  Y +0  Z +0 °/s"
            setTextColor(COL_TXT_2)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 11f)
            typeface = Typeface.MONOSPACE
            setLineSpacing(dp(2).toFloat(), 1f)
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply {
                marginStart = dp(10)
            }
        }
        top.addView(imuReadoutText)
        box.addView(top)

        val btnRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { topMargin = dp(8) }
        }

        phoneImuBtn = makeActionButton("Phone IMU") {
            if (!hasHardwareAccel) {
                toast("No hardware accelerometer found; drag the pad to tilt")
                return@makeActionButton
            }
            usePhoneImu = !usePhoneImu
            registerSensorsIfNeeded()
            refreshButtonStyles()
        }.apply {
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1.25f).apply {
                marginEnd = dp(6)
            }
        }

        val shakeBtn = makeActionButton("Shake") {
            sim?.triggerShake()
        }.apply {
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 0.9f).apply {
                marginEnd = dp(6)
            }
        }

        val wristBtn = makeActionButton("Wrist") {
            sim?.triggerWristRaise()
        }.apply {
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 0.9f).apply {
                marginEnd = dp(6)
            }
        }

        val flatBtn = makeActionButton("Flat") {
            usePhoneImu = false
            registerSensorsIfNeeded()
            sim?.resetImuFlat()
            refreshButtonStyles()
        }.apply {
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 0.8f)
        }

        btnRow.addView(phoneImuBtn)
        btnRow.addView(shakeBtn)
        btnRow.addView(wristBtn)
        btnRow.addView(flatBtn)
        box.addView(btnRow)

        return box
    }

    private fun buildHwTab(): View {
        val box = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
        }

        val row1 = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
        qspiBtn = makeActionButton("QSPI 80MHz") {
            qspiMhz = if (qspiMhz == 80) 40 else 80
            applyHwConfig()
        }.apply {
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply {
                marginEnd = dp(6)
            }
        }
        wifiBtn = makeActionButton("Wi-Fi") {
            wifiEnabled = !wifiEnabled
            applyHwConfig()
        }.apply {
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply {
                marginEnd = dp(6)
            }
        }
        bleBtn = makeActionButton("BLE 5.0") {
            bleEnabled = !bleEnabled
            applyHwConfig()
        }.apply {
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
        }
        row1.addView(qspiBtn)
        row1.addView(wifiBtn)
        row1.addView(bleBtn)
        box.addView(row1)

        val row2 = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { topMargin = dp(6) }
        }
        dualCoreBtn = makeActionButton("Dual-Core") {
            dualCoreEnabled = !dualCoreEnabled
            applyHwConfig()
        }.apply {
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply {
                marginEnd = dp(6)
            }
        }
        pacingBtn = makeActionButton("1:1 Pacing") {
            realtimePacing = !realtimePacing
            refreshButtonStyles()
        }.apply {
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply {
                marginEnd = dp(6)
            }
        }
        tearOverlayBtn = makeActionButton("Tear Line") {
            showTearOverlay = !showTearOverlay
            watchView.showTearOverlay = showTearOverlay
            refreshButtonStyles()
        }.apply {
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
        }
        row2.addView(dualCoreBtn)
        row2.addView(pacingBtn)
        row2.addView(tearOverlayBtn)
        box.addView(row2)

        val bleRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { topMargin = dp(8) }
        }
        bleInput = EditText(this).apply {
            setText("Hello from Android")
            setTextColor(COL_TXT_1)
            setHintTextColor(COL_TXT_2)
            hint = "BLE GATT RX payload"
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 12.5f)
            isSingleLine = true
            setPadding(dp(10), dp(7), dp(10), dp(7))
            background = roundedBg(COL_CARD, 10)
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply {
                marginEnd = dp(6)
            }
        }
        val sendBleBtn = makeActionButton("Send BLE") {
            if (!bleEnabled) {
                bleEnabled = true
                applyHwConfig()
            }
            val msg = bleInput.text.toString()
            if (msg.isNotEmpty()) {
                sim?.injectBleRx(msg)
                toast("Injected BLE RX: $msg")
            }
        }
        bleRow.addView(bleInput)
        bleRow.addView(sendBleBtn)
        box.addView(bleRow)

        return box
    }

    private fun buildPerfTab(): View {
        val box = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
        }

        frametimeGraph = FrametimeGraphView(this).apply {
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                dp(68)
            )
        }
        box.addView(frametimeGraph)

        perfMetricsText = TextView(this).apply {
            text = "Frame 16.67 ms | CPU 0.00 ms | DMA 0.00 ms"
            setTextColor(COL_TXT_2)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 11f)
            typeface = Typeface.MONOSPACE
            setLineSpacing(dp(2).toFloat(), 1f)
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { topMargin = dp(6) }
        }
        box.addView(perfMetricsText)

        perfWarningText = TextView(this).apply {
            visibility = View.GONE
            setTextColor(COL_CORAL)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 11f)
            typeface = Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { topMargin = dp(4) }
        }
        box.addView(perfWarningText)

        return box
    }

    private fun buildOsTab(): View {
        val box = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
        }

        val chipsScroll = HorizontalScrollView(this).apply {
            isHorizontalScrollBarEnabled = false
        }
        val chipsRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
        }

        val openFileBtn = makeActionButton("Open .wasm...") {
            openWasmLauncher.launch(arrayOf("*/*"))
        }.apply {
            background = roundedBg(COL_BTN_ON, 10, COL_BLUE)
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { marginEnd = dp(6) }
        }
        chipsRow.addView(openFileBtn)

        for (assetName in listBundledWasmAssets()) {
            val shortName = assetName.removeSuffix(".wasm")
            val chip = makeActionButton(shortName) {
                loadWasmFromAsset(assetName)
            }.apply {
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT
                ).apply { marginEnd = dp(6) }
            }
            chipsRow.addView(chip)
        }

        val nativeBtn = makeActionButton("Native Starter") {
            loadedOsName = "Native Starter OS"
            sim?.loadNativeStarter()
            stepAndRenderOnce()
        }
        chipsRow.addView(nativeBtn)

        chipsScroll.addView(chipsRow)
        box.addView(chipsScroll)

        osStatusText = TextView(this).apply {
            text = "Loaded: $loadedOsName"
            setTextColor(COL_TXT_2)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 10.5f)
            typeface = Typeface.MONOSPACE
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { topMargin = dp(6) }
        }
        box.addView(osStatusText)

        serialScroll = ScrollView(this).apply {
            background = roundedBg(COL_CARD, 10)
            setPadding(dp(8), dp(6), dp(8), dp(6))
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                dp(88)
            ).apply { topMargin = dp(6) }
        }
        serialLogText = TextView(this).apply {
            text = "[UART0] Booting..."
            setTextColor(COL_MINT)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 10.5f)
            typeface = Typeface.MONOSPACE
        }
        serialScroll.addView(serialLogText)
        box.addView(serialScroll)

        return box
    }

    private fun applyHwConfig() {
        sim?.setHardwareConfig(qspiMhz, wifiEnabled, bleEnabled, dualCoreEnabled)
        refreshButtonStyles()
    }

    private fun refreshTabVisibility() {
        for ((tab, view) in tabContainers) {
            view.visibility = if (tab == activeTab) View.VISIBLE else View.GONE
        }
        for ((tab, btn) in tabButtons) {
            val active = tab == activeTab
            btn.background = roundedBg(
                if (active) COL_BTN_ON else COL_BTN,
                10,
                if (active) COL_BLUE else COL_STROKE
            )
            btn.setTextColor(if (active) COL_TXT_1 else COL_TXT_2)
        }
    }

    private fun refreshButtonStyles() {
        fun styleToggle(btn: TextView, active: Boolean, activeStroke: Int = COL_BLUE) {
            btn.background = roundedBg(
                if (active) COL_BTN_ON else COL_BTN,
                10,
                if (active) activeStroke else COL_STROKE
            )
            btn.setTextColor(if (active) COL_TXT_1 else COL_TXT_2)
        }

        styleToggle(phoneImuBtn, usePhoneImu, COL_MINT)
        phoneImuBtn.text = if (usePhoneImu) "Phone IMU: ON" else "Phone IMU: OFF"

        styleToggle(qspiBtn, qspiMhz == 80, if (qspiMhz == 80) COL_MINT else COL_CORAL)
        qspiBtn.text = "QSPI ${qspiMhz}MHz"

        styleToggle(wifiBtn, wifiEnabled, COL_CYAN)
        styleToggle(bleBtn, bleEnabled, COL_BLUE)
        styleToggle(dualCoreBtn, dualCoreEnabled, COL_MINT)
        styleToggle(pacingBtn, realtimePacing, COL_MINT)
        styleToggle(tearOverlayBtn, showTearOverlay, COL_CORAL)
        styleToggle(pauseBtn, paused, COL_AMBER)
    }

    private fun toast(msg: String) {
        Toast.makeText(this, msg, Toast.LENGTH_SHORT).show()
    }
}
