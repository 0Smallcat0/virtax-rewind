#pragma once
#include <stddef.h>

/* Knows %s, %d and %u, without widths. */
__attribute__((format(printf, 3, 4))) int snprintf(char *to, size_t room, const char *format, ...);
