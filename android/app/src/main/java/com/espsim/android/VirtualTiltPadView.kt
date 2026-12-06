package com.espsim.android

import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.util.AttributeSet
import android.view.MotionEvent
import android.view.View

/**
 * Interactive 2D tilt visualizer & touch drag pad for QMI8658 IMU inspection and manual tilt
 * testing (e.g. on Android Emulator or when Phone IMU is paused).
 */
class VirtualTiltPadView @JvmOverloads constructor(
    context: Context,
    attrs: AttributeSet? = null
) : View(context, attrs) {

    var onDragTilt: ((dx: Float, dy: Float, dtSec: Float) -> Unit)? = null

    private var normX = 0f
    private var normY = 0f
    private var lastX = 0f
    private var lastY = 0f
    private var lastEventMs = 0L

    private val bgPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.rgb(12, 16, 24)
        style = Paint.Style.FILL
    }
    private val gridPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.argb(90, 90, 108, 138)
        strokeWidth = 2f
        style = Paint.Style.STROKE
    }
    private val dotPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.rgb(56, 189, 248)
        style = Paint.Style.FILL
    }
    private val haloPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.argb(65, 56, 189, 248)
        style = Paint.Style.FILL
    }

    fun setGravity(axG: Float, ayG: Float) {
        // Match AmideOS tilt direction: tilt_x = -ax, tilt_y = ay
        normX = (-axG).coerceIn(-1f, 1f)
        normY = ayG.coerceIn(-1f, 1f)
        invalidate()
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        val cx = width * 0.5f
        val cy = height * 0.5f
        val r = (minOf(width, height) * 0.5f - 6f).coerceAtLeast(10f)

        canvas.drawCircle(cx, cy, r, bgPaint)
        canvas.drawCircle(cx, cy, r, gridPaint)
        canvas.drawCircle(cx, cy, r * 0.5f, gridPaint)
        canvas.drawLine(cx - r, cy, cx + r, cy, gridPaint)
        canvas.drawLine(cx, cy - r, cx, cy + r, gridPaint)

        val px = cx + normX * (r * 0.82f)
        val py = cy + normY * (r * 0.82f)
        canvas.drawCircle(px, py, 14f, haloPaint)
        canvas.drawCircle(px, py, 7f, dotPaint)
    }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                parent?.requestDisallowInterceptTouchEvent(true)
                lastX = event.x
                lastY = event.y
                lastEventMs = event.eventTime
                return true
            }
            MotionEvent.ACTION_MOVE -> {
                val dx = event.x - lastX
                val dy = event.y - lastY
                val dt = ((event.eventTime - lastEventMs).coerceAtLeast(4L)) / 1000f
                lastX = event.x
                lastY = event.y
                lastEventMs = event.eventTime
                onDragTilt?.invoke(dx, dy, dt)
                return true
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                parent?.requestDisallowInterceptTouchEvent(false)
                return true
            }
        }
        return super.onTouchEvent(event)
    }
}
