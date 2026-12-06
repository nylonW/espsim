package com.espsim.android

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RadialGradient
import android.graphics.RectF
import android.graphics.Shader
import android.util.AttributeSet
import android.view.HapticFeedbackConstants
import android.view.MotionEvent
import android.view.View
import java.nio.ByteBuffer
import kotlin.math.hypot
import kotlin.math.min

/**
 * Interactive 466x466 circular AMOLED watch viewport with brushed titanium bezel,
 * physical side PWR/BOOT buttons, optional TE tearing scanline overlay, and
 * 1:1 2-point CST9217 capacitive touch mapping.
 */
class WatchSurfaceView @JvmOverloads constructor(
    context: Context,
    attrs: AttributeSet? = null
) : View(context, attrs) {

    interface Listener {
        fun onWatchTouch(count: Int, x0: Int, y0: Int, id0: Int, x1: Int, y1: Int, id1: Int)
        fun onSideButtonsChanged(bootPressed: Boolean, pwrPressed: Boolean)
    }

    var listener: Listener? = null
    var showTearOverlay: Boolean = true
    var lastTearRow: Int = -1

    private val framebuffer: Bitmap = Bitmap.createBitmap(
        NativeSim.DISPLAY_SIZE,
        NativeSim.DISPLAY_SIZE,
        Bitmap.Config.ARGB_8888
    )

    private var cx = 0f
    private var cy = 0f
    private var screenRadius = 0f
    private var bezelOuterRadius = 0f

    private val screenRect = RectF()
    private val clipPath = Path()
    private val pwrBtnRect = RectF()
    private val bootBtnRect = RectF()

    private var pwrPointerId = MotionEvent.INVALID_POINTER_ID
    private var bootPointerId = MotionEvent.INVALID_POINTER_ID
    private var activeTouch0: Pair<Float, Float>? = null
    private var activeTouch1: Pair<Float, Float>? = null

    private val bitmapPaint = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG)
    private val glowPaint = Paint(Paint.ANTI_ALIAS_FLAG)
    private val bezelFillPaint = Paint(Paint.ANTI_ALIAS_FLAG)
    private val bezelRimPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        color = Color.argb(120, 160, 185, 225)
    }
    private val innerRecessPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        color = Color.argb(230, 6, 8, 12)
    }
    private val tearPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.argb(220, 251, 113, 133)
        strokeWidth = 4f
    }
    private val touchRingPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        color = Color.argb(135, 79, 139, 255)
        strokeWidth = 3f
    }
    private val sideBtnPaint = Paint(Paint.ANTI_ALIAS_FLAG)
    private val sideBtnStroke = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        color = Color.argb(140, 150, 170, 200)
        strokeWidth = 2f
    }
    private val sideLabelPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.argb(180, 175, 190, 215)
        textAlign = Paint.Align.LEFT
        textSize = 24f
    }

    fun updateFramebuffer(pixelBuf: ByteBuffer, tearRow: Int) {
        pixelBuf.rewind()
        framebuffer.copyPixelsFromBuffer(pixelBuf)
        lastTearRow = tearRow
        invalidate()
    }

    /** Release any active touches or held side buttons (e.g. on pause / focus loss). */
    fun clearActiveInputs() {
        val hadBtn = pwrPointerId != MotionEvent.INVALID_POINTER_ID ||
            bootPointerId != MotionEvent.INVALID_POINTER_ID
        val hadTouch = activeTouch0 != null || activeTouch1 != null
        pwrPointerId = MotionEvent.INVALID_POINTER_ID
        bootPointerId = MotionEvent.INVALID_POINTER_ID
        activeTouch0 = null
        activeTouch1 = null
        if (hadBtn) {
            listener?.onSideButtonsChanged(bootPressed = false, pwrPressed = false)
        }
        if (hadTouch) {
            listener?.onWatchTouch(0, 0, 0, 0, 0, 0, 1)
        }
        if (hadBtn || hadTouch) {
            invalidate()
        }
    }

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        super.onSizeChanged(w, h, oldw, oldh)
        val density = resources.displayMetrics.density
        // Leave slight room on the right for physical PWR & BOOT buttons
        val sideAllowance = 26f * density
        val usableW = (w - sideAllowance * 2f).coerceAtLeast(64f)
        val usableH = (h - 16f * density).coerceAtLeast(64f)
        val maxOuterDiam = min(usableW, usableH)

        cx = w * 0.5f - 6f * density
        cy = h * 0.5f
        bezelOuterRadius = maxOuterDiam * 0.5f
        screenRadius = bezelOuterRadius * 0.905f

        screenRect.set(
            cx - screenRadius,
            cy - screenRadius,
            cx + screenRadius,
            cy + screenRadius
        )
        clipPath.reset()
        clipPath.addCircle(cx, cy, screenRadius, Path.Direction.CW)

        glowPaint.shader = RadialGradient(
            cx,
            cy,
            bezelOuterRadius * 1.18f,
            intArrayOf(
                Color.argb(54, 79, 139, 255),
                Color.argb(18, 56, 189, 248),
                Color.TRANSPARENT
            ),
            floatArrayOf(0.70f, 0.88f, 1.0f),
            Shader.TileMode.CLAMP
        )

        bezelFillPaint.shader = LinearGradient(
            cx - bezelOuterRadius,
            cy - bezelOuterRadius,
            cx + bezelOuterRadius,
            cy + bezelOuterRadius,
            intArrayOf(
                Color.rgb(58, 66, 82),
                Color.rgb(24, 29, 38),
                Color.rgb(42, 48, 60),
                Color.rgb(16, 19, 26)
            ),
            floatArrayOf(0f, 0.35f, 0.72f, 1f),
            Shader.TileMode.CLAMP
        )
        bezelRimPaint.strokeWidth = 1.6f * density
        innerRecessPaint.strokeWidth = 3.2f * density

        val btnW = 14f * density
        val btnH = 44f * density
        val btnX = cx + bezelOuterRadius - 2f * density
        pwrBtnRect.set(btnX, cy - bezelOuterRadius * 0.42f - btnH * 0.5f, btnX + btnW, cy - bezelOuterRadius * 0.42f + btnH * 0.5f)
        bootBtnRect.set(btnX, cy + bezelOuterRadius * 0.36f - btnH * 0.5f, btnX + btnW, cy + bezelOuterRadius * 0.36f + btnH * 0.5f)
        sideLabelPaint.textSize = 9.5f * density
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        if (screenRadius <= 0f) return

        val density = resources.displayMetrics.density

        // Ambient glow behind watch
        canvas.drawCircle(cx, cy, bezelOuterRadius * 1.18f, glowPaint)

        // Physical right-side buttons (PWR top, BOOT bottom)
        drawSideButton(canvas, pwrBtnRect, "PWR", pwrPointerId != MotionEvent.INVALID_POINTER_ID, density)
        drawSideButton(canvas, bootBtnRect, "BOOT", bootPointerId != MotionEvent.INVALID_POINTER_ID, density)

        // Metallic circular watch casing & rim
        canvas.drawCircle(cx, cy, bezelOuterRadius, bezelFillPaint)
        canvas.drawCircle(cx, cy, bezelOuterRadius - density, bezelRimPaint)
        canvas.drawCircle(cx, cy, screenRadius + 1.6f * density, innerRecessPaint)

        // 466x466 circular AMOLED glass (brightness scaling is already applied by Co5300Display)
        canvas.save()
        canvas.clipPath(clipPath)
        canvas.drawColor(Color.BLACK)
        canvas.drawBitmap(framebuffer, null, screenRect, bitmapPaint)

        // Optional TE tearing scanline marker
        if (showTearOverlay && lastTearRow in 0 until NativeSim.DISPLAY_SIZE) {
            val tearY = screenRect.top + (lastTearRow.toFloat() / NativeSim.DISPLAY_SIZE) * screenRect.height()
            canvas.drawLine(screenRect.left, tearY, screenRect.right, tearY, tearPaint)
        }

        // Subtle live CST9217 touch feedback circles
        activeTouch0?.let { (tx, ty) ->
            canvas.drawCircle(tx, ty, 16f * density, touchRingPaint)
        }
        activeTouch1?.let { (tx, ty) ->
            canvas.drawCircle(tx, ty, 16f * density, touchRingPaint)
        }

        canvas.restore()
    }

    private fun drawSideButton(
        canvas: Canvas,
        rect: RectF,
        label: String,
        pressed: Boolean,
        density: Float
    ) {
        val drawRect = RectF(rect)
        if (pressed) {
            drawRect.offset(-2.5f * density, 0f)
            sideBtnPaint.color = Color.rgb(79, 139, 255)
        } else {
            sideBtnPaint.color = Color.rgb(44, 52, 66)
        }
        val corner = 5f * density
        canvas.drawRoundRect(drawRect, corner, corner, sideBtnPaint)
        canvas.drawRoundRect(drawRect, corner, corner, sideBtnStroke)
        canvas.drawText(
            label,
            rect.right + 4f * density,
            rect.centerY() + 3.5f * density,
            sideLabelPaint
        )
    }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        val density = resources.displayMetrics.density
        val pad = 16f * density
        val pwrHit = RectF(pwrBtnRect.left - pad, pwrBtnRect.top - pad, pwrBtnRect.right + pad * 2f, pwrBtnRect.bottom + pad)
        val bootHit = RectF(bootBtnRect.left - pad, bootBtnRect.top - pad, bootBtnRect.right + pad * 2f, bootBtnRect.bottom + pad)

        val action = event.actionMasked
        val actionIdx = event.actionIndex
        val actionId = event.getPointerId(actionIdx)

        var buttonsChanged = false
        when (action) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> {
                val px = event.getX(actionIdx)
                val py = event.getY(actionIdx)
                if (pwrHit.contains(px, py) && pwrPointerId == MotionEvent.INVALID_POINTER_ID) {
                    pwrPointerId = actionId
                    buttonsChanged = true
                    performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP)
                } else if (bootHit.contains(px, py) && bootPointerId == MotionEvent.INVALID_POINTER_ID) {
                    bootPointerId = actionId
                    buttonsChanged = true
                    performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP)
                }
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> {
                if (actionId == pwrPointerId) {
                    pwrPointerId = MotionEvent.INVALID_POINTER_ID
                    buttonsChanged = true
                }
                if (actionId == bootPointerId) {
                    bootPointerId = MotionEvent.INVALID_POINTER_ID
                    buttonsChanged = true
                }
            }
            MotionEvent.ACTION_CANCEL -> {
                if (pwrPointerId != MotionEvent.INVALID_POINTER_ID || bootPointerId != MotionEvent.INVALID_POINTER_ID) {
                    pwrPointerId = MotionEvent.INVALID_POINTER_ID
                    bootPointerId = MotionEvent.INVALID_POINTER_ID
                    buttonsChanged = true
                }
            }
        }

        if (buttonsChanged) {
            listener?.onSideButtonsChanged(
                bootPressed = bootPointerId != MotionEvent.INVALID_POINTER_ID,
                pwrPressed = pwrPointerId != MotionEvent.INVALID_POINTER_ID
            )
            invalidate()
        }

        // Collect up to 2 active touchscreen contacts mapped to 466x466 CST9217 coordinates
        var count = 0
        var x0 = 0
        var y0 = 0
        var id0 = 0
        var x1 = 0
        var y1 = 0
        var id1 = 1
        activeTouch0 = null
        activeTouch1 = null

        val skipIdx = if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_POINTER_UP) {
            actionIdx
        } else {
            -1
        }

        if (action != MotionEvent.ACTION_CANCEL && screenRadius > 1f) {
            for (i in 0 until event.pointerCount) {
                if (i == skipIdx) continue
                val pid = event.getPointerId(i)
                if (pid == pwrPointerId || pid == bootPointerId) continue
                val px = event.getX(i)
                val py = event.getY(i)
                val dist = hypot(px - cx, py - cy)
                if (dist <= bezelOuterRadius * 1.05f) {
                    val nx = ((px - screenRect.left) / screenRect.width()).coerceIn(0f, 1f)
                    val ny = ((py - screenRect.top) / screenRect.height()).coerceIn(0f, 1f)
                    val wx = (nx * (NativeSim.DISPLAY_SIZE - 1)).toInt()
                    val wy = (ny * (NativeSim.DISPLAY_SIZE - 1)).toInt()
                    if (count == 0) {
                        x0 = wx
                        y0 = wy
                        id0 = pid
                        activeTouch0 = px to py
                        count = 1
                    } else if (count == 1) {
                        x1 = wx
                        y1 = wy
                        id1 = pid
                        activeTouch1 = px to py
                        count = 2
                        break
                    }
                }
            }
        }

        listener?.onWatchTouch(count, x0, y0, id0, x1, y1, id1)
        invalidate()
        return true
    }
}
