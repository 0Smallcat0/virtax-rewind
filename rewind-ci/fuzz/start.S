# The VMM enters here in long mode with its own identity map and a small stack.
.global _start
.section .text.start, "ax"
_start:
    cli
    cld
    lea kit_stack_top(%rip), %rsp
    xor %ebp, %ebp
    call kit_main
1:  hlt
    jmp 1b

# One entry of 16 bytes for each fault, which leaves the same frame whether or
# not the processor pushed an error code.
.balign 16
.global kit_entries
kit_entries:
i = 0
.rept 32
    .balign 16
    .if (i == 8) || ((i >= 10) && (i <= 14)) || (i == 17) || (i == 21) || (i == 29) || (i == 30)
    .else
    push $0
    .endif
    push $i
    jmp entered
    i = i + 1
.endr
entered:
    push %rbp
    mov %rsp, %rdi
    cld
    and $-16, %rsp
    call kit_fault

# kit_segments(descriptor of the GDT): loads it with its code segment and task.
.global kit_segments
kit_segments:
    lgdt (%rdi)
    mov $0x10, %eax
    mov %eax, %ds
    mov %eax, %es
    mov %eax, %ss
    mov $0x18, %eax
    ltr %ax
    pop %rax
    push $0x08
    push %rax
    lretq
.section .note.GNU-stack, "", @progbits
