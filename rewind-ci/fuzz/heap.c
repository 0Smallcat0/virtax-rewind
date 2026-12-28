#include "heap.h"

#include "kit.h"

enum { PAGE = 4096, SLOTS = 480, CANARY = 16 };

/* Every second page belongs to a slot, those between them to nobody. */
static uint8_t room[SLOTS * 2][PAGE] __attribute__((aligned(4096)));
static uint16_t lengths[SLOTS];
static uint32_t last;

void heap_start(void)
{
    for (uint32_t i = 0; i < SLOTS * 2; i++)
        kit_hide(room[i]);
}

void *heap_alloc(size_t length)
{
    if (!length || length > PAGE - CANARY)
        return NULL;
    /* The slot freed longest ago as far as possible, so that what is freed
     * stays unmapped for long. */
    for (uint32_t i = 1; i <= SLOTS; i++) {
        uint32_t slot = (last + i) % SLOTS;
        if (lengths[slot])
            continue;
        last = slot;
        lengths[slot] = (uint16_t)length;
        uint8_t *page = room[slot * 2], *at = page + PAGE - length;
        kit_show(page);
        memset(at - CANARY, 0xc5, CANARY);
        memset(at, 0xa7, length);
        return at;
    }
    return NULL;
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
}
