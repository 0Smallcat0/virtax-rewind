# A read past a page in erofs, on mainline Linux

[seed-54](seed-54/found.txt) found it at input 1,788,515, after 3.7 hours. In
[another run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52485982652)
[seed 102](../fuzz-erofs-52485982652/seed-102/found.txt) met it again at input
342,442, after 1.1 hours. Both times the same input ended the same way in a
machine started for it. The kernel is
[`ec4bfec84a86`](https://github.com/torvalds/linux/commit/ec4bfec84a86) with KASAN.

What the input changes: a compressed file whose list of extents has 4-byte
records. In front of such a list stands the disk address where the data
starts. The input makes that address all ones. The kernel takes this value to
mean 8-byte records, so it reads four bytes more than each record has. For the last
record of a metadata page these four bytes lie in the next page.

[report.txt](report.txt) is the kernel's full report for the input of seed 54, mounted
and read by hand in a guest without the fuzzer. Lines the kernel marks as
uncertain are left out.

The [patch](https://lore.kernel.org/all/20261230083850.696126-1-noiroao@gmail.com/)
goes by the size of the records. It was sent on 30 December 2026. The maintainer
[preferred it](https://lore.kernel.org/all/azU0ELLC4_uG_r2s@MacBookPro.fritz.box/)
to [another developer's fix](https://lore.kernel.org/all/20261229055945.677287-2-cui.tao@linux.dev/)
of 29 December and [asked us to drop one more line](https://lore.kernel.org/all/azUx_TaqPZRp7R99@MacBookPro.fritz.box/).
[Version 2](https://lore.kernel.org/all/20261231070400.1549757-1-noiroao@gmail.com/)
without that line was sent on 31 December 2026.
Both the other developer ([mail](https://lore.kernel.org/all/20261231093245.1488336-1-cui.tao@linux.dev/))
and the maintainer ([mail](https://lore.kernel.org/all/azYqCNPMZ9LBD887@MacBookPro.fritz.box/)) gave it a Reviewed-by,
and the maintainer [applied it](https://git.kernel.org/pub/scm/linux/kernel/git/xiang/erofs.git/commit/?id=d7037fc42ef0439d7ae793d756ddbb5b40262fb8)
to the erofs fixes branch the same day.
The disk image went to the maintainers alone, as the
[kernel's rules](https://docs.kernel.org/process/security-bugs.html) ask for a
reproducer.
