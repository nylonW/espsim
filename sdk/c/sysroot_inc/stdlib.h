#ifndef _ESP_STDLIB_H
#define _ESP_STDLIB_H
#include <stddef.h>
int abs(int x);
long labs(long x);
int atoi(const char *s);
long strtol(const char *s, char **endptr, int base);
unsigned long strtoul(const char *s, char **endptr, int base);
int rand(void);
void srand(unsigned int seed);
#endif
