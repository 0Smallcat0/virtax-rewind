# Long mode and identity mapping come from the VMM's ordinary ELF boot.
# Mailbox at 2 MiB. The point is in the wait loop with one pending NMI.
# The page at 1 GiB is that at 0x302000 (holding 1) at the point; afterwards the
# guest maps the one at 0x303000 (holding 2) there and goes on reading it.
.global _start
.text
_start:
    cli
    mov $0x200000, %edi
    lea handler(%rip), %rax
    mov %ax, 0x180020
    movw $8, 0x180022
    movw $0x8e00, 0x180024
    shr $16, %rax
    mov %ax, 0x180026
    lidt descriptor(%rip)
    movq $0x300003, 0xa008
    movq $0x301003, 0x300000
    movq $0x302003, 0x301000
    movq $1, 0x302000
    movq $2, 0x303000
    mov $0x40000000, %ebx
    movq $1, (%rdi)
wait_for_nmi:
    pause
    cmpq $0, 8(%rdi)
    je wait_for_nmi
    mov (%rbx), %rax
    mov %rax, 48(%rdi)
    movq $0x303003, 0x301000
    invlpg (%rbx)
    mov 16(%rdi), %rax
    mov %rax, 24(%rdi)
    mov $0x3ff, %dx
    mov $0x5a, %al
    out %al, %dx
    mov $0xcf8, %dx
    mov $0x80000800, %eax
    out %eax, %dx
    mov $0x0b, %al
    out %al, $0x70
    rdtsc
    shl $32, %rdx
    or %rdx, %rax
    mov %rax, 32(%rdi)
    mov $0xdeadbeef, %r12d
    mov $16, %ecx
    lea 0x1000(%rdi), %rsi
write_page:
    mov %r12, (%rsi)
    add $4096, %rsi
    loop write_page
count:
    incq 16(%rdi)
    mov (%rbx), %rax
    mov %rax, 56(%rdi)
    rdtsc
    shl $32, %rdx
    or %rdx, %rax
    cmp 32(%rdi), %rax
    jae count
    movq $1, 40(%rdi)
    jmp count
handler:
    incq 8(%rdi)
    iretq
descriptor:
    .word 4095
    .quad 0x180000
