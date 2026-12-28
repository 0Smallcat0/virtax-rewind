/* A reader of small files with two faults of a program that was written to
 * read one file and exit, and is now kept running:
 *
 *   file    'V' 'X' version records
 *   record  kind length data
 *   'S'     stores its data in a slot, under the name data[0]
 *   'R'     renames; '#' as the first byte takes the name through the aliases
 *
 * The planted bug: the aliases are made by the first 'S' of the program's
 * life, and an 'R' '#' before it writes through a null pointer. It takes a
 * magic, a version, a kind and a mark to get there, one inside the other, and
 * a program in which no earlier file has stored anything.
 *
 * The leak: a slot is never given back. One file cannot run out of them, for
 * it has at most 8 records and there are 64 slots. Many files in one life can,
 * and then crash the program at a place no single file can crash it at.
 *
 * Built with -DRING, the program writes over its oldest slot instead. Then
 * nothing ever ends its life, and once a file has stored something the planted
 * bug cannot be seen any more. */
#include "kit.h"

enum { SLOTS = 64, ROOM = 32, RECORDS = 8 };

struct slot {
    uint8_t used, name, length, data[ROOM];
};

static struct slot slots[SLOTS];
static uint8_t names[256];
static uint8_t *aliases;

static struct slot *unused(void)
{
#ifdef RING
    static uint8_t next;
    return &slots[next++ % SLOTS];
#endif
    for (int i = 0; i < SLOTS; i++)
        if (!slots[i].used)
            return &slots[i];
    return NULL;
}

static void store(const uint8_t *data, uint8_t length)
{
    if (!aliases) {
        for (int i = 0; i < 256; i++)
            names[i] = (uint8_t)i;
        aliases = names;
    }
    struct slot *slot = unused();
    slot->used = 1;
    slot->name = aliases[data[0]];
    slot->length = length < ROOM ? length : ROOM;
    memcpy(slot->data, data, slot->length);
}

static void rename(const uint8_t *data, uint8_t length)
{
    if (length < 2)
        return;
    if (data[0] == '#') {
        aliases[data[1]] = data[length - 1];
        return;
    }
    for (int i = 0; i < SLOTS; i++)
        if (slots[i].used && slots[i].name == data[0])
            slots[i].name = data[1];
}

void target_start(void) {}

void target_input(const uint8_t *input, size_t length)
{
    if (length < 3)
        return;
    if (input[0] != 'V')
        return;
    if (input[1] != 'X')
        return;
    if (input[2] != 3)
        return;
    size_t at = 3;
    for (int i = 0; i < RECORDS && at + 2 < length; i++) {
        uint8_t kind = input[at], size = input[at + 1];
        at += 2;
        if (size > length - at)
            size = (uint8_t)(length - at);
        if (kind == 'S')
            store(input + at, size);
        else if (kind == 'R')
            rename(input + at, size);
        at += size;
    }
}
