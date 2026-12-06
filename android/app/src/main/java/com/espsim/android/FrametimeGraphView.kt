package com.espsim.android

import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.DashPathEffect
import android.graphics.Paint
import android.graphics.Path
import android.util.AttributeSet
import android.view.View

/**
 * Compact scrolling frametime sparkline with a 16.67 ms (60 FPS) budget guide line.
 */
class FrametimeGraphView @JvmOverloads constructor(
    context: Context,
    attrs: AttributeSet? = null
) : View(context, attrs) {

    private val capacity = 96
    private val samples = FloatArray(capacity) { 16.67f }
    private var cursor = 0
    private var filled = 0

    private val bgPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.rgb(12, 16, 24)
        style = Paint.Style.FILL
    }
    private val budgetPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.argb(120, 52, 211, 153)
        strokeWidth = 2f
        style = Paint.Style.STROKE
        pathEffect = DashPathEffect(floatArrayOf(8f, 6f), 0f)
    }
    private val linePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        strokeWidth = 3.5f
        style = Paint.Style.STROKE
        strokeCap = Paint.Cap.ROUND
        strokeJoin = Paint.Join.ROUND
    }
    private val fillPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.FILL
    }
    private val labelPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.argb(165, 153, 166, 190)
        textSize = 24f
    }

    private val linePath = Path()
    private val fillPath = Path()

    fun pushSample(frameTimeMs: Float) {
        samples[cursor] = frameTimeMs.coerceIn(1f, 60f)
        cursor = (cursor + 1) % capacity
        if (filled < capacity) filled++
        invalidate()
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        val w = width.toFloat()
        val h = height.toFloat()
        if (w <= 4f || h <= 4f) return

        val density = resources.displayMetrics.density
        canvas.drawRoundRect(0f, 0f, w, h, 10f * density, 10f * density, bgPaint)

        val maxMs = 42f
        val padY = 6f * density
        val usableH = (h - padY * 2f).coerceAtLeast(1f)

        // 16.67 ms (60 FPS) budget line
        val budgetY = h - padY - (16.67f / maxMs) * usableH
        canvas.drawLine(0f, budgetY, w, budgetY, budgetPaint)

        labelPaint.textSize = 9.5f * density
        canvas.drawText("16.7ms (60 FPS)", 8f * density, budgetY - 4f * density, labelPaint)

        if (filled < 2) return

        val latest = samples[(cursor - 1 + capacity) % capacity]
        val lineColor = when {
            latest <= 17.5f -> Color.rgb(52, 211, 153) // mint
            latest <= 34.0f -> Color.rgb(251, 191, 36) // amber
            else -> Color.rgb(251, 113, 133) // coral
        }
        linePaint.color = lineColor
        fillPaint.color = Color.argb(38, Color.red(lineColor), Color.green(lineColor), Color.blue(lineColor))

        linePath.reset()
        fillPath.reset()

        val startIdx = (cursor - filled + capacity) % capacity
        val stepX = w / (capacity - 1).toFloat()
        val offsetX = (capacity - filled) * stepX

        for (i in 0 until filled) {
            val ms = samples[(startIdx + i) % capacity]
            val x = offsetX + i * stepX
            val y = h - padY - (ms.coerceAtMost(maxMs) / maxMs) * usableH
            if (i == 0) {
                linePath.moveTo(x, y)
                fillPath.moveTo(x, h)
                fillPath.lineTo(x, y)
            } else {
                linePath.lineTo(x, y)
                fillPath.lineTo(x, y)
            }
        }
        fillPath.lineTo(offsetX + (filled - 1) * stepX, h)
        fillPath.close()

        canvas.drawPath(fillPath, fillPaint)
        canvas.drawPath(linePath, linePaint)
    }
}
