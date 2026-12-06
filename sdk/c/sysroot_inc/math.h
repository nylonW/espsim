#ifndef _ESP_MATH_H
#define _ESP_MATH_H
static inline float fabsf(float x) { return x < 0.0f ? -x : x; }
static inline double fabs(double x) { return x < 0.0 ? -x : x; }
float sqrtf(float x);
double sqrt(double x);
float floorf(float x);
float ceilf(float x);
#endif
