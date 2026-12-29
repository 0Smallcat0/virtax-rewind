#include "heap.h"

#include "kit.h"

enum { PAGE = 4096, SLOTS = 480, RESTING = 16, CANARY = 16 };

/* Every second page belongs to a slot, those between them to nobody. */
static uint8_t room[SLOTS * 2][PAGE] __attribute__((aligned(4096)));
static uint16_t lengths[SLOTS];
/* The slots to give out, the last one first: an input then writes to few
 * pages, each of which costs the host a fault and a page to bring back. */
static uint16_t ready[SLOTS];
static uint32_t count;
/* What was just freed is not given out before as many others were freed
 * after it, so that a use after it faults. */
static uint16_t resting[RESTING];
static uint32_t frees;

void heap_start(void)
{
    for (uint32_t i = 0; i < SLOTS * 2; i++)
        kit_hide(room[i]);
    for (uint32_t i = 0; i < SLOTS; i++)
        ready[count++] = (uint16_t)(SLOTS - 1 - i);
}

void *heap_alloc(size_t length)
{
    if (!length || length > PAGE - CANARY || !count)
        return NULL;
    uint32_t slot = ready[--count];
    lengths[slot] = (uint16_t)length;
    uint8_t *page = room[slot * 2], *at = page + PAGE - length;
    kit_show(page);
    memset(at - CANARY, 0xc5, CANARY);
    memset(at, 0xa7, length);
    return at;
}

void *heap_zeroed(size_t count, size_t length)
{
    size_t all;
    if (__builtin_mul_overflow(count, length, &all))
        return NULL;
    void *at = heap_alloc(all);
    return at ? memset(at, 0, all) : NULL;
}

void heap_free(void *at)
{
    size_t offset = (size_t)((uintptr_t)at - (uintptr_t)room), slot = offset / PAGE / 2;
    if (offset >= sizeof room || !lengths[slot] || (uint8_t *)at != room[slot * 2] + PAGE - lengths[slot])
        kit_fail("freed what is not allocated");
    for (size_t i = 1; i <= CANARY; i++)
        if (((uint8_t *)at)[-(ptrdiff_t)i] != 0xc5)
            kit_fail("written before an allocation");
    lengths[slot] = 0;
    kit_hide(room[slot * 2]);
    uint16_t *rest = &resting[frees++ % RESTING];
    if (frees > RESTING)
        ready[count++] = *rest;
    *rest = (uint16_t)slot;
}
