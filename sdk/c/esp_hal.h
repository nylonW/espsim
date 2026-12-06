/**
 * espsim C/C++ HAL — Waveshare ESP32-S3-Touch-AMOLED-1.75C
 *
 * Compile your C / C++ / LVGL / SquareLine Studio UI to `wasm32-freestanding`
 * (zero WASI imports) exporting `os_init()` and `os_frame()`, then drag & drop
 * the resulting `.wasm` onto `espsim`!
 */

#ifndef ESP_HAL_H
#define ESP_HAL_H

#include <stdint.h>
#include <stdbool.h>

#ifdef __cplusplus
extern "C" {
#endif

#define ESP_IMPORT(name) \
    __attribute__((import_module("env"), import_name(#name)))

#define ESP_EXPORT(name) \
    __attribute__((export_name(#name)))

#define ESP_DISPLAY_WIDTH     466u
#define ESP_DISPLAY_HEIGHT    466u

#define ESP_COLOR_MODE_RGB565 0x55u
#define ESP_COLOR_MODE_RGB888 0x77u

#define ESP_MEM_INTERNAL_SRAM 0u
#define ESP_MEM_PSRAM         1u

typedef struct {
    uint8_t active;
    uint8_t id;
    uint16_t x;
    uint16_t y;
} EspTouchPoint;

typedef struct {
    uint8_t count;
    EspTouchPoint points[2];
} EspTouchState;

typedef struct {
    float ax;
    float ay;
    float az;
    float gx;
    float gy;
    float gz;
    float temp_c;
} EspImuSample;

typedef struct {
    uint16_t battery_mv;
    uint8_t battery_pct;
    uint8_t charging;
    uint8_t vbus_present;
    uint16_t power_mw;
} EspPmicStatus;

typedef struct {
    uint16_t year;
    uint8_t month;
    uint8_t day;
    uint8_t hour;
    uint8_t minute;
    uint8_t second;
} EspRtcDateTime;

typedef struct {
    uint8_t boot_pressed;
    uint8_t pwr_pressed;
    uint8_t boot_just_pressed;
    uint8_t pwr_just_pressed;
} EspButtonState;

#if defined(__STDC_VERSION__) && __STDC_VERSION__ >= 201112L
_Static_assert(sizeof(EspTouchPoint) == 6, "EspTouchPoint ABI mismatch");
_Static_assert(sizeof(EspTouchState) == 14, "EspTouchState ABI mismatch");
_Static_assert(sizeof(EspImuSample) == 28, "EspImuSample ABI mismatch");
_Static_assert(sizeof(EspPmicStatus) == 8, "EspPmicStatus ABI mismatch");
_Static_assert(sizeof(EspRtcDateTime) == 8, "EspRtcDateTime ABI mismatch");
_Static_assert(sizeof(EspButtonState) == 4, "EspButtonState ABI mismatch");
#endif

/* ── Display: Chipone CO5300 466x466 Circular AMOLED over 4-bit QSPI ── */
ESP_IMPORT(esp_display_set_colmod) void esp_display_set_colmod(uint32_t mode);
ESP_IMPORT(esp_display_set_brightness) void esp_display_set_brightness(uint32_t brightness);
ESP_IMPORT(esp_display_set_te_enabled) void esp_display_set_te_enabled(uint32_t enabled);
ESP_IMPORT(esp_display_wait_te) void esp_display_wait_te(void);
ESP_IMPORT(esp_display_flush_rect) void esp_display_flush_rect(
    uint32_t x,
    uint32_t y,
    uint32_t w,
    uint32_t h,
    uint32_t ptr,
    uint32_t len,
    uint32_t src_region,
    uint32_t async_dma
);
ESP_IMPORT(esp_display_flush_rect_from_psram) void esp_display_flush_rect_from_psram(
    uint32_t x,
    uint32_t y,
    uint32_t w,
    uint32_t h,
    uint32_t psram_addr,
    uint32_t async_dma
);
ESP_IMPORT(esp_display_wait_dma_done) void esp_display_wait_dma_done(void);
ESP_IMPORT(esp_display_is_dma_busy) uint32_t esp_display_is_dma_busy(void);
ESP_IMPORT(esp_display_scanline) uint32_t esp_display_scanline(void);

/* ── Sensors & Physical Buttons ── */
ESP_IMPORT(esp_touch_read) void esp_touch_read(EspTouchState *out_ptr);
ESP_IMPORT(esp_imu_read) void esp_imu_read(EspImuSample *out_ptr);
ESP_IMPORT(esp_pmic_read) void esp_pmic_read(EspPmicStatus *out_ptr);
ESP_IMPORT(esp_rtc_read) void esp_rtc_read(EspRtcDateTime *out_ptr);
ESP_IMPORT(esp_buttons_read) void esp_buttons_read(EspButtonState *out_ptr);

/* ── 8 MB Octal PSRAM (32 KB 4-way LRU DCache) ── */
ESP_IMPORT(esp_psram_alloc) int32_t esp_psram_alloc(uint32_t bytes);
ESP_IMPORT(esp_psram_reset_heap) void esp_psram_reset_heap(void);
ESP_IMPORT(esp_psram_read_u16) uint32_t esp_psram_read_u16(uint32_t addr);
ESP_IMPORT(esp_psram_write_u16) void esp_psram_write_u16(uint32_t addr, uint32_t val);
ESP_IMPORT(esp_psram_read_slice) void esp_psram_read_slice(uint32_t addr, void *dst_ptr, uint32_t len);
ESP_IMPORT(esp_psram_write_slice) void esp_psram_write_slice(uint32_t addr, const void *src_ptr, uint32_t len);
ESP_IMPORT(esp_report_sram_usage) void esp_report_sram_usage(uint32_t bytes);

/* ── Timing & Diagnostics ── */
ESP_IMPORT(esp_time_us) uint64_t esp_time_us(void);
ESP_IMPORT(esp_delay_us) void esp_delay_us(uint32_t us);
ESP_IMPORT(esp_log_str) void esp_log_str(const char *ptr, uint32_t len);
ESP_IMPORT(esp_set_debug_label) void esp_set_debug_label(const char *ptr, uint32_t len);

#ifdef __cplusplus
}
#endif

#endif /* ESP_HAL_H */
