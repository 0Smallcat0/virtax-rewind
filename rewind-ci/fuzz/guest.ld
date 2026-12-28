/* The pages the host reads and writes come first, at a fixed address. The
 * counters follow the report in its page: one page to read after a run. */
ENTRY(_start)
SECTIONS
{
    . = 0x200000;
    .mail : { KEEP(*(.mail)) }
    . = 0x201000;
    .order : { KEEP(*(.order)) }
    . = 0x202000;
    .report : {
        KEEP(*(.report))
        . = ALIGN(64);
        kit_counters = .;
        PROVIDE_HIDDEN(__start___sancov_cntrs = .);
        KEEP(*(__sancov_cntrs))
        PROVIDE_HIDDEN(__stop___sancov_cntrs = .);
        kit_counters_end = .;
    }
    . = ALIGN(4096);
    kit_text = .;
    .text : { KEEP(*(.text.start)) *(.text .text.*) }
    . = ALIGN(4096);
    kit_text_end = .;
    .rodata : {
        *(.rodata .rodata.*)
        . = ALIGN(16);
        kit_places = .;
        PROVIDE_HIDDEN(__start___sancov_pcs = .);
        KEEP(*(__sancov_pcs))
        PROVIDE_HIDDEN(__stop___sancov_pcs = .);
        kit_places_end = .;
        *(.init_array .init_array.* .ctors .ctors.*)
    }
    . = ALIGN(4096);
    kit_rodata_end = .;
    .kit : { *(.bss.kit) }
    . = ALIGN(4096);
    kit_watched = .;
    .data : { *(.data .data.*) }
    .bss : {
        *(.bss .bss.* COMMON)
        . = ALIGN(4096);
        kit_watched_end = .;
        kit_stack_guard = .;
        . += 0x1000;
        . += 0x10000;
        kit_stack_top = .;
        . += 0x2000;
        kit_fault_stack_top = .;
    }
    kit_end = .;
    ASSERT(. < 0x800000, "the guest does not fit its memory")
    /DISCARD/ : { *(.comment) *(.note .note.*) *(.eh_frame) }
}
