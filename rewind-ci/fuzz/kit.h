/* What a guest of the fuzzer is built on: no operating system, no libc.
 * A target gives target_start, run once before the point, and target_input,
 * run for each input. */
#pragma once
#include <stddef.h>
#include <stdint.h>

void target_start(void);
void target_input(const uint8_t *input, size_t length);

/* Ends the run as a crash, with words for the host. */
__attribute__((noreturn)) void kit_fail(const char *words);

/* Takes a page of the target's data away, so that an access to it faults, and
 * gives it back. */
void kit_hide(void *page);
void kit_show(void *page);

void *memcpy(void *to, const void *from, size_t length);
void *memmove(void *to, const void *from, size_t length);
void *memset(void *to, int byte, size_t length);
int memcmp(const void *left, const void *right, size_t length);
size_t strlen(const char *text);
