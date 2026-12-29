/* The guest's side of the fuzzer (the host's is worker/vmm/src/vm/rewind/fuzz.rs).
 *
 * The guest maps its memory itself, page by page: nothing at address 0, the
 * program read-only, data not executable, an unmapped page under the stack.
 * A stray access is therefore a fault, and a fault is a report and a ring of
 * the doorbell instead of a triple fault, which would end the processor. */
#include "kit.h"

#define PAGE 4096ul
#define MEMORY (8ul << 20)
#define DOORBELL 0x5f0
#define MOST (PAGE - 64)

enum { RUNNING, DONE, CRASH };

/* Written once, before the point. The host looks for it at a fixed address. */
struct mail {
    uint64_t magic, order, most, report, counters, counters_size, places, places_size, watched, watched_size;
};
/* Written by the host. The guest waits for a turn other than its last. */
struct order {
    volatile uint64_t turn;
    uint64_t length;
    uint64_t unused[6];
    uint8_t input[MOST];
};
struct report {
    uint64_t status, vector, error, rip, rsp, address, turn, depth;
    uint64_t trace[16];
    char words[64];
    uint64_t wrote;
};
struct frame {
    uint64_t rbp, vector, error, rip, cs, flags, rsp, ss;
};

__attribute__((section(".mail"))) struct mail mail;
__attribute__((section(".order"))) struct order order;
__attribute__((section(".report"))) struct report report;

extern uint8_t kit_text[], kit_text_end[], kit_rodata_end[];
extern uint8_t kit_stack_guard[], kit_stack_top[], kit_fault_stack_top[];
extern uint8_t kit_watched[], kit_watched_end[];
extern uint8_t kit_counters[], kit_counters_end[], kit_places[], kit_places_end[];
extern uint8_t kit_entries[];
void kit_segments(const void *descriptor);

#define TABLES (MEMORY / (2ul << 20))
#define DIRTY (1ul << 6)
/* The kit's own data is kept apart from the target's, which is watched. */
#define KIT __attribute__((section(".bss.kit"), aligned(4096)))
KIT static uint64_t top[512];
KIT static uint64_t second[512];
KIT static uint64_t third[512];
KIT static volatile uint64_t pages[TABLES * 512];
KIT static uint64_t gates[64];
KIT static uint32_t task[26];
KIT static uint64_t segments[5];

struct descriptor {
    uint16_t limit;
    uint64_t base;
} __attribute__((packed));

/* Coverage is compiled into the target only. The constructors the compiler
 * makes for it are never run, but name these. */
void __sanitizer_cov_8bit_counters_init(char *from, char *to) { (void)from, (void)to; }
void __sanitizer_cov_pcs_init(const uintptr_t *from, const uintptr_t *to) { (void)from, (void)to; }

static void map(void)
{
    /* Accessed and dirty are set from the start, so that the processor does
     * not write to these tables, but for the dirty bits looked at below. */
    const uint64_t table = 0x63, data = 0x63 | 1ul << 63, constant = 0x61 | 1ul << 63, code = 0x61;
    uint32_t low, high;

    for (uint64_t at = PAGE; at < MEMORY; at += PAGE) {
        uint64_t kind = data;
        if (at >= (uint64_t)kit_text && at < (uint64_t)kit_text_end)
            kind = code;
        else if (at >= (uint64_t)kit_text_end && at < (uint64_t)kit_rodata_end)
            kind = constant;
        else if (at == (uint64_t)kit_stack_guard)
            continue;
        else if (at > (uint64_t)kit_stack_guard && at < (uint64_t)kit_stack_top)
            kind &= ~DIRTY;
        pages[at / PAGE] = at | kind;
    }
    for (uint64_t i = 0; i < TABLES; i++)
        third[i] = (uint64_t)&pages[i * 512] | table;
    second[0] = (uint64_t)third | table;
    top[0] = (uint64_t)second | table;
    /* EFER.NXE, the new tables, then CR0.WP. */
    __asm__ volatile("rdmsr" : "=a"(low), "=d"(high) : "c"(0xc0000080));
    __asm__ volatile("wrmsr" : : "a"(low | 1u << 11), "d"(high), "c"(0xc0000080));
    __asm__ volatile("mov %0, %%cr3" : : "r"(top) : "memory");
    uint64_t control;
    __asm__ volatile("mov %%cr0, %0" : "=r"(control));
    __asm__ volatile("mov %0, %%cr0" : : "r"(control | 1u << 16) : "memory");
}

static void faults(void)
{
    /* Every fault runs on a stack of its own, so that an overflow of the
     * target's stack is reported as well. */
    uint64_t stack = (uint64_t)kit_fault_stack_top;
    task[9] = (uint32_t)stack;
    task[10] = (uint32_t)(stack >> 32);
    task[25] = sizeof task << 16;
    uint64_t base = (uint64_t)task;
    segments[1] = 0x00af9b000000fffful;
    segments[2] = 0x00cf93000000fffful;
    segments[3] = (sizeof task - 1) | (base & 0xffffff) << 16 | 0x89ul << 40 | (base >> 24 & 0xff) << 56;
    segments[4] = base >> 32;
    struct descriptor gdt = { sizeof segments - 1, (uint64_t)segments };
    kit_segments(&gdt);
    for (uint64_t i = 0; i < 32; i++) {
        uint64_t entry = (uint64_t)kit_entries + i * 16;
        gates[i * 2] = (entry & 0xffff) | 0x08ul << 16 | 1ul << 32 | 0x8eul << 40 | (entry >> 16 & 0xffff) << 48;
        gates[i * 2 + 1] = entry >> 32;
    }
    struct descriptor idt = { sizeof gates - 1, (uint64_t)gates };
    __asm__ volatile("lidt %0" : : "m"(idt));
}

/* How many pages of the target's data were written since this was last asked.
 * With none, the target is as it was, and the host need not bring it back. */
static uint64_t written(void)
{
    uint64_t count = 0;

    for (uint64_t at = (uint64_t)kit_watched; at < (uint64_t)kit_watched_end; at += PAGE) {
        if (pages[at / PAGE] & DIRTY) {
            pages[at / PAGE] &= ~DIRTY;
            count++;
        }
    }
    if (count)
        __asm__ volatile("mov %0, %%cr3" : : "r"(top) : "memory");
    return count;
}

/* The dirty bit stays with a page that is taken away: written() counts it. */
void kit_hide(void *page)
{
    pages[(uint64_t)page / PAGE] &= ~1ul;
    __asm__ volatile("invlpg (%0)" : : "r"(page) : "memory");
}

void kit_show(void *page)
{
    pages[(uint64_t)page / PAGE] |= 1ul;
}

static void ring(void)
{
    __asm__ volatile("outb %b0, %w1" : : "a"(1), "d"(DOORBELL) : "memory");
}

/* The return addresses of the callers, as far as the frame pointers stay on
 * the target's stack and go up. */
static void trace(uint64_t frame)
{
    uint64_t low = (uint64_t)kit_stack_guard + PAGE, high = (uint64_t)kit_stack_top - 16;
    while (report.depth < 16 && frame >= low && frame <= high && !(frame & 7)) {
        uint64_t *at = (uint64_t *)frame;
        if (!at[1])
            break;
        report.trace[report.depth++] = at[1];
        if (at[0] <= frame)
            break;
        frame = at[0];
    }
}

__attribute__((noreturn)) static void crashed(void)
{
    report.status = CRASH;
    ring();
    for (;;)
        __asm__ volatile("cli; hlt");
}

__attribute__((noreturn, used)) void kit_fault(const struct frame *frame)
{
    report.vector = frame->vector;
    report.error = frame->error;
    report.rip = frame->rip;
    report.rsp = frame->rsp;
    if (frame->vector == 14)
        __asm__ volatile("mov %%cr2, %0" : "=r"(report.address));
    trace(frame->rbp);
    crashed();
}

__attribute__((noreturn, noinline)) void kit_fail(const char *words)
{
    report.vector = 256;
    report.rip = (uint64_t)__builtin_return_address(0);
    report.rsp = (uint64_t)__builtin_frame_address(0);
    for (size_t i = 0; i + 1 < sizeof report.words && words[i]; i++)
        report.words[i] = words[i];
    trace((uint64_t)__builtin_frame_address(0));
    crashed();
}

__attribute__((noreturn, used)) void kit_main(void)
{
    uint64_t turn = 0;

    map();
    faults();
    target_start();
    mail.order = (uint64_t)&order;
    mail.most = MOST;
    mail.report = (uint64_t)&report;
    mail.counters = (uint64_t)kit_counters;
    mail.counters_size = (uint64_t)(kit_counters_end - kit_counters);
    mail.places = (uint64_t)kit_places;
    mail.places_size = (uint64_t)(kit_places_end - kit_places);
    mail.watched = (uint64_t)kit_watched;
    mail.watched_size = (uint64_t)(kit_watched_end - kit_watched);
    written();
    __asm__ volatile("" : : : "memory");
    *(volatile uint64_t *)&mail.magic = 0x317a7a7566787600ul;
    for (;;) {
        /* What a target left on the stack is no part of its state, but a
         * faulty one may read it: it is gone before the next input. */
        uint64_t from = (uint64_t)kit_stack_guard + PAGE, length;
        while (!(pages[from / PAGE] & DIRTY))
            from += PAGE;
        __asm__ volatile("mov %%rsp, %1; sub %0, %1; rep stosb" : "+D"(from), "=&c"(length) : "a"(0) : "memory");
        if (turn) {
            __asm__ volatile("" : : : "memory");
            report.status = DONE;
            ring();
        }
        /* The point is taken here. */
        while (order.turn == turn)
            __asm__ volatile("pause");
        turn = order.turn;
        report.status = RUNNING;
        target_input(order.input, order.length);
        report.turn = turn;
        report.wrote = written();
    }
}

void *memcpy(void *to, const void *from, size_t length)
{
    void *start = to;
    __asm__ volatile("rep movsb" : "+D"(to), "+S"(from), "+c"(length) : : "memory");
    return start;
}

void *memmove(void *to, const void *from, size_t length)
{
    if ((uintptr_t)to - (uintptr_t)from >= length)
        return memcpy(to, from, length);
    uint8_t *into = to;
    const uint8_t *out = from;
    while (length--)
        ((volatile uint8_t *)into)[length] = out[length];
    return to;
}

void *memset(void *to, int byte, size_t length)
{
    void *start = to;
    __asm__ volatile("rep stosb" : "+D"(to), "+c"(length) : "a"(byte) : "memory");
    return start;
}

int memcmp(const void *left, const void *right, size_t length)
{
    const volatile uint8_t *a = left, *b = right;
    for (size_t i = 0; i < length; i++)
        if (a[i] != b[i])
            return a[i] - b[i];
    return 0;
}

size_t strlen(const char *text)
{
    const volatile char *end = text;
    while (*end)
        end++;
    return (size_t)(end - text);
}
