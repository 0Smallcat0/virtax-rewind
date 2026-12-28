/* A heap that turns a stray access into a fault: each allocation ends at the
 * end of a page of its own, the page after it is never mapped, and a page is
 * mapped only while it is allocated. */
#pragma once
#include <stddef.h>

/* Before the first allocation. */
void heap_start(void);
/* NULL for nothing, for more than a page and when all pages are taken. */
void *heap_alloc(size_t length);
void *heap_zeroed(size_t count, size_t length);
void heap_free(void *at);
