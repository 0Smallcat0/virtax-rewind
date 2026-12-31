# A fuzzer that goes back after every input

An input leaves a kernel changed, or dead, and what the next one meets is no
longer what the test began with. Here every input meets the same machine. The
guest is taken at the point where it waits for an input, and
[goes back there](worker/vmm/src/vm/rewind/fuzz.rs) when it has answered,
crashed or hung. Virtax can do that today by starting a new machine from the
point each time, so the [fuzzer](worker/vmm/src/bin/virtax-fuzz) does it both
ways, and the tables below are the difference.

The guest and the host share a few pages and a doorbell, a port that KVM turns
into an event by itself. The compiler counts the edges the target takes, and an
input that reaches a new one is kept and changed further. As long as these counts
agree, a seed makes the same inputs whichever way the guest goes back.

## Bugs of the Linux kernel, found again

An input is a disk: the [guest](rewind-ci/fuzz/linux/fuzz.c), Linux 6.6 as it was
released, with KASAN, mounts it as squashfs, walks its directories and reads its
files. The fuzzer began with [ten valid images](rewind-ci/fuzz/linux/samples.sh)
made by `mksquashfs`, and the run fails if the kernel does not take each of them
without harm. These bugs have been fixed since. They show what the tool finds,
and are no news.

| Median (lowest to highest) of the seeds | Rewind in place | A machine started |
| --- | ---: | ---: |
| Inputs a second, first 10 s | 762 (701 to 850) | 24 (21 to 27) |
| Inputs a second, whole run | 307 (275 to 338) | 17 (15 to 18) |
| The first 10 s without the hangs | 890 (701 to 905) | 24 (22 to 27) |
| The whole run without the hangs | 310 (280 to 343) | 17 (15 to 18) |
| Inputs | 367,832 (329,741 to 405,710) | 276,098 (244,460 to 290,965) |
| Of these hung | 78 (48 to 120) | 79 (53 to 149) |
| Seconds waited for them | 16 (10 to 24) | 79 (53 to 149) |
| Pages written by an input | 572 (528 to 659) | – |
| Edges reached | 459 (456 to 464) | 461 (457 to 463) |

| Rewinding against starting, each seed on its own runner | Times as many inputs a second |
| --- | ---: |
| The whole run | 17.0 (15.1 to 21.4) |
| The whole run without the hangs | 17.1 (15.3 to 21.5) |

Each seed's ratio is counted from the `executions` and `seconds` in its
`campaign.csv`, in the second row less `hangs` and `hung_seconds`. The median is
taken of the five ratios.

| One input of the middle seed, µs | Rewind in place | A machine started |
| --- | ---: | ---: |
| Choosing the input | 1 | 2 |
| The way back | 1,087 | 768 |
| The guest runs the input | 2,034 | 26,717 |
| Its page faults, by the host | 136 | 19,084 |
| Reading what it reached | 1 | 2 |
| Taking the old machine down | 0 | 11,370 |
| Judging what it did | 3 | 6 |
| Together | 3,262 | 57,950 |
| Measured: the whole run, by input | 3,262 | 57,951 |
| Not accounted for | 0.8 | 1.5 |

| Until the first bug, seed | 1 | 2 | 3 | 4 | 5 |
| --- | ---: |---: |---: |---: |---: |
| Rewind in place | 7.7 s | 0.16 s | 3.0 s | 11.9 s | 1.4 s |
| A machine started | 4.9 min | 1.5 s | 1.9 min | 7.4 min | 52.6 s |

| Fix | Its words | Rewind in place: seeds | after | A machine started: seeds | after |
| --- | --- | ---: | ---: |---: | ---: |
| [`3d2f0cb66c90`](https://github.com/torvalds/linux/commit/3d2f0cb66c90) | Squashfs: check block offset is not negative | 5 | 3.0 s (0.16 s to 23.6 s) | 5 | 1.9 min (1.5 s to 15.2 min) |
| [`be383effaee3`](https://github.com/torvalds/linux/commit/be383effaee3) | Squashfs: check the inode number is not the invalid value of zero | 5 | 9.7 s (2.0 s to 75.6 s) | 5 | 5.5 min (69.7 s to 12.5 min) |
| [`984ed0567f5d`](https://github.com/torvalds/linux/commit/984ed0567f5d) | Squashfs: fix variable overflow triggered by sysbot | 5 | 18.6 s (6.9 s to 5.7 min) | 4 | 10.8 min (4.6 min to 50.2 min) |
| [`6b847d65f5b0`](https://github.com/torvalds/linux/commit/6b847d65f5b0) | Squashfs: check metadata block offset is within range | 5 | 1.9 min (58.8 s to 5.0 min) | 5 | 46.6 min (21.9 min to 212.0 min) |

| Crashes tried again from a fresh guest | Of this table, came again | All others that did not |
| --- | ---: | ---: |
| Rewind in place | 20 of 20 | 0 |
| A machine started | 19 of 19 | 0 |

A crash is put down to a fix only when that fix alone, on top of 6.6, [makes the
same input run to its end](rewind-ci/fuzz/attribute.py).

All of it is [one run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52687856324),
with its [raw files and recordings](results/fuzz-linux-52687856324): seeds 1 to 5,
each on a runner of its own (three AMD EPYC, two Intel Xeon), first 20 minutes
with the rewind, then up to 16,000 seconds with machines started, for no more
inputs than the rewind had run. The rate falls during a run both ways, and more
with the rewind. So the first 10 seconds flatter it, and the whole run is the
one to quote: 17.0 times as many inputs a second.

With seed 1 [CVE-2024-26982](https://nvd.nist.gov/vuln/detail/CVE-2024-26982)
(`be383effaee3`) is found at input 7,166 both ways: after 7.7 s with the rewind
([recording](results/fuzz-linux-52687856324/seed-1/linux-release-rewind-1.cast))
and after 295.8 s with a machine started for each input
([recording](results/fuzz-linux-52687856324/seed-1/linux-release-start-1.cast)).

## The same with lwIP

lwIP 2.2.1 runs [without an operating system](rewind-ci/fuzz/lwip/lwip.c), as a
device on two networks with its servers and clients up, and an input is the
frames that arrive. It began with [ordinary
conversations](rewind-ci/fuzz/lwip/seeds.py) and the samples lwIP has for its own
fuzzer. Checksums are not looked at, as a card that has checked them would have
it.

| Median (lowest to highest) of the seeds | Rewind in place | A machine started |
| --- | ---: | ---: |
| Inputs a second, first 10 s | 3,836 (2,296 to 3,941) | 66 (61 to 68) |
| Inputs a second, whole run | 3,398 (2,072 to 3,478) | 63 (56 to 63) |
| The first 10 s without the hangs | 3,836 (2,296 to 3,941) | 66 (61 to 68) |
| The whole run without the hangs | 3,398 (2,072 to 3,478) | 63 (56 to 63) |
| Inputs | 2,038,697 (1,243,213 to 2,086,702) | 1,064,319 (951,853 to 1,071,011) |
| Of these hung | 0 (0 to 0) | 0 (0 to 0) |
| Seconds waited for them | 0 (0 to 0) | 0 (0 to 0) |
| Pages written by an input | 61 (61 to 62) | – |
| Edges reached | 3,719 (3,692 to 3,781) | 3,642 (3,603 to 3,710) |

| Rewinding against starting, each seed on its own runner | Times as many inputs a second |
| --- | ---: |
| The whole run | 54.3 (37.0 to 55.5) |
| The whole run without the hangs | 54.3 (37.0 to 55.5) |

| One input of the middle seed, µs | Rewind in place | A machine started |
| --- | ---: | ---: |
| Choosing the input | 4 | 14 |
| The way back | 93 | 782 |
| The guest runs the input | 185 | 1,570 |
| Its page faults, by the host | 1 | 1,670 |
| Reading what it reached | 0 | 2 |
| Taking the old machine down | 0 | 11,817 |
| Judging what it did | 10 | 18 |
| Together | 294 | 15,872 |
| Measured: the whole run, by input | 294 | 15,873 |
| Not accounted for | 0.1 | 1.4 |

| Until the first bug, seed | 1 | 2 | 3 | 4 | 5 |
| --- | ---: |---: |---: |---: |---: |
| Rewind in place | 0.22 s | 0.15 s | 0.37 s | 0.03 s | 0.23 s |
| A machine started | 11.9 s | 9.8 s | 25.1 s | 1.4 s | 9.0 s |

| Fix | Its words | Rewind in place: seeds | after | A machine started: seeds | after |
| --- | --- | ---: | ---: |---: | ---: |
| [`dc08cf7e7144`](https://github.com/lwip-tcpip/lwip/commit/dc08cf7e7144) | etharp: restore missing etharp_input length check | 5 | 0.26 s (0.11 s to 0.83 s) | 5 | 14.7 s (7.3 s to 53.4 s) |
| [`d5523bbfd1c4`](https://github.com/lwip-tcpip/lwip/commit/d5523bbfd1c4) | ip4: Add length check in ip4_input | 5 | 0.30 s (0.14 s to 0.81 s) | 5 | 15.1 s (9.1 s to 52.2 s) |
| [`3d896ba0a37f`](https://github.com/lwip-tcpip/lwip/commit/3d896ba0a37f) | tcp_in: Add bounds check for next option byte | 5 | 0.31 s (0.03 s to 0.99 s) | 5 | 19.3 s (1.4 s to 54.7 s) |
| [`b079393117b9`](https://github.com/lwip-tcpip/lwip/commit/b079393117b9) | ip6: Add length check in ip6_input | 5 | 0.59 s (0.41 s to 1.2 s) | 5 | 38.1 s (25.3 s to 47.6 s) |
| [`ab2f69c7d898`](https://github.com/lwip-tcpip/lwip/commit/ab2f69c7d898) | mdns: Fix copying of invalid search result domains | 5 | 0.82 s (0.22 s to 2.1 s) | 5 | 53.1 s (11.9 s to 2.2 min) |
| [`102f8ffb151e`](https://github.com/lwip-tcpip/lwip/commit/102f8ffb151e) | ip4: Verify packet len before reading UDP header | 5 | 2.6 s (1.2 s to 8.2 s) | 5 | 2.7 min (76.1 s to 7.2 min) |
| [`3b94c1abb752`](https://github.com/lwip-tcpip/lwip/commit/3b94c1abb752) | tcp: fix receiving out-of-window segment with TCP_QUEUE_OOSEQ==1 | 5 | 4.6 s (2.0 s to 40.6 s) | 5 | 4.7 min (1.8 min to 27.2 min) |
| [`0a65e654943c`](https://github.com/lwip-tcpip/lwip/commit/0a65e654943c) | nd6: Parse options instead of only using first | 5 | 17.8 s (12.5 s to 29.0 s) | 5 | 15.8 min (9.4 min to 28.4 min) |
| [`315de84e7924`](https://github.com/lwip-tcpip/lwip/commit/315de84e7924) | netbiosns: fix netbiosns_name_decode reading oob of the receive buffer | 4 | 4.0 min (96.2 s to 6.7 min) | 2 | 90.2 min (63.6 min to 116.8 min) |
| [`e98415014aca`](https://github.com/lwip-tcpip/lwip/commit/e98415014aca) | snmp: bound pbuf-stream copy by the bytes after the pbuf offset | 2 | 9.4 min (9.2 min to 9.7 min) | 0 |  |
| [`91036878c158`](https://github.com/lwip-tcpip/lwip/commit/91036878c158) | ip6: Add length check for extension options | 1 | 1.8 min | 1 | 89.7 min |

| Crashes tried again from a fresh guest | Of this table, came again | All others that did not |
| --- | ---: | ---: |
| Rewind in place | 47 of 47 | 0 |
| A machine started | 43 of 43 | 0 |

Again [one run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52690558145)
([raw files](results/fuzz-lwip-52690558145)): seeds 1 to 5, each on a runner of
its own (all AMD EPYC, four of them the 9V45), 600 seconds with the rewind, then
up to 17,000 with machines started, for no more inputs. How many times as many
depends on the processor: 37.0 on the EPYC 7763 of seed 5, 49.2 to 55.5 on the
others. `e98415014aca` is
[CVE-2026-119053](https://nvd.nist.gov/vuln/detail/CVE-2026-119053).

## How much to believe

- Both ways of one seed ran on the same runner, one after the other, and the
  seeds on five runners. Those are virtual machines themselves, where every exit
  of the guest costs far more than on bare metal.
- The machine started here is the bare one, in the VMM process that is there
  already, and without the rest of the platform. A good part of taking it down
  is a wait of 5 ms in Virtax's code, which is in the tables as a part of its
  own. Virtax gives
  [0.09 s](https://github.com/boxd-sh/virtax/blob/v0.1.25/README.md) from the
  call to the first command in a machine started from a point.
- An input counts as hung after 0.2 s in a guest that was rewound, and after 1 s
  in a machine started for it, which is slower at everything. So the tables
  give each rate with the hangs and without.
- Published by others, on other machines and for other targets:
  [Nyx-Net](https://arxiv.org/pdf/2111.03013),
  which resets a machine in place too, 13 to about 2,750 inputs a second for 13
  network servers on bare metal, with changes to KVM;
  [JANUS](https://sanidhya.github.io/pubs/2019/janus.pdf), which fuzzes file
  systems, 1.4 s to put a KVM snapshot back and 10.7 ms with the kernel built as
  a library.
- [One run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52730936708)
  gave 2,000 inputs each to a guest that had been rewound and to a machine
  started for it. None differs in the guest's answer or in the count of any
  edge, with lwIP and with Linux 6.6, and with lwIP in no byte of memory either
  but the two pages where Virtax tells a started machine who it is. Linux keeps
  the time in its memory, so that is not compared there.
- A Linux guest is not the same to the last count for ever. With seed 5 all four
  bugs were found at the same inputs both ways, the last at 55,644; with seed 3
  the two ways had parted before input 13,231. So a bug found late may be found
  at another input the other way, or not within the time, as one of seed 2.
- [A planted bug](rewind-ci/fuzz/planted.c), only to test the fuzzer itself,
  behind four conditions one inside the other, and only in a program that no
  earlier input has changed. Five seeds of
  [one run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52731298161)
  ([raw files](results/fuzz-planted-52731298161/campaigns.csv)):

| | Found by | After |
| --- | ---: | ---: |
| Rewind in place | 5 of 5 | 5.2 to 44.4 s |
| A machine started, seed 2 to the same input | 1 of 1 | 490.1 s, 5.2 s with rewinds |
| Never going back | 5 of 5 | 0.1 to 4.7 s, among 4,659 to 9,264 false crashes in 10 s |
| Rewind when needed, without looking at the edges | 0 of 5 | 10 s each |

## Known bugs it did not find

The lists of fixes to look for were made by hand from the public history of
[squashfs](rewind-ci/fuzz/linux/fixes.txt) and of
[lwIP](rewind-ci/fuzz/lwip/fixes.txt), 12 and 21 commits. No crash was put down
to the others. Of squashfs these are
[`2dbaa75748ac`](https://github.com/torvalds/linux/commit/2dbaa75748ac),
[`c3af7e460a52`](https://github.com/torvalds/linux/commit/c3af7e460a52),
[`4f99357dadbf`](https://github.com/torvalds/linux/commit/4f99357dadbf),
[`8d03bce0dcb2`](https://github.com/torvalds/linux/commit/8d03bce0dcb2),
[`c28b0ca029ed`](https://github.com/torvalds/linux/commit/c28b0ca029ed),
[`f5a1b04e5df2`](https://github.com/torvalds/linux/commit/f5a1b04e5df2),
[`8c7aad767518`](https://github.com/torvalds/linux/commit/8c7aad767518),
[`c68e0068a236`](https://github.com/torvalds/linux/commit/c68e0068a236).
`8d03bce0dcb2` mends a leak of memory, which no single input can crash on. Of
lwIP they are
[`73d2c4f12872`](https://github.com/lwip-tcpip/lwip/commit/73d2c4f12872),
[`777e6d40d510`](https://github.com/lwip-tcpip/lwip/commit/777e6d40d510),
[`6a3a9442077b`](https://github.com/lwip-tcpip/lwip/commit/6a3a9442077b),
[`3a3182b05ee4`](https://github.com/lwip-tcpip/lwip/commit/3a3182b05ee4),
[`73b45e264293`](https://github.com/lwip-tcpip/lwip/commit/73b45e264293),
[`78dca753de57`](https://github.com/lwip-tcpip/lwip/commit/78dca753de57),
[`3d1c9bff5327`](https://github.com/lwip-tcpip/lwip/commit/3d1c9bff5327),
[`d08f4773edd0`](https://github.com/lwip-tcpip/lwip/commit/d08f4773edd0),
[`56b29f8bcfae`](https://github.com/lwip-tcpip/lwip/commit/56b29f8bcfae),
[`8e92e1185f71`](https://github.com/lwip-tcpip/lwip/commit/8e92e1185f71).

## New bugs

**An unfixed bug in erofs, on [mainline Linux](https://github.com/torvalds/linux/commit/ec4bfec84a86).**
[Seed 54](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52440544536) met it at input 1,788,515, after 3.7 hours: the kernel
reads past the end of a metadata page. The input ended the same way in a machine
started for it. [The folder of the find](results/fuzz-erofs-52440544536) has the
kernel's report, what the input changes and this replay. In
[a second run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52485982652), one of nine seeds with 3.5 hours each
[met it again](results/fuzz-erofs-52485982652/seed-102/found.txt) after 1.1 hours.
That was on 29 December 2026. On the same day [another developer's fix](https://lore.kernel.org/all/20261229055945.677287-2-cui.tao@linux.dev/)
for it went to the list. The maintainer of erofs [preferred our patch](https://lore.kernel.org/all/20261230083850.696126-1-noiroao@gmail.com/)
of 30 December ([the mail](https://lore.kernel.org/all/azU0ELLC4_uG_r2s@MacBookPro.fritz.box/))
and [asked us to drop one more line](https://lore.kernel.org/all/azUx_TaqPZRp7R99@MacBookPro.fritz.box/).
[Version 2](https://lore.kernel.org/all/20261231070400.1549757-1-noiroao@gmail.com/)
without that line was sent on 31 December 2026.
Both the other developer ([mail](https://lore.kernel.org/all/20261231093245.1488336-1-cui.tao@linux.dev/))
and the maintainer ([mail](https://lore.kernel.org/all/azYqCNPMZ9LBD887@MacBookPro.fritz.box/)) gave it a Reviewed-by,
and the maintainer [applied it](https://git.kernel.org/pub/scm/linux/kernel/git/xiang/erofs.git/commit/?id=d7037fc42ef0439d7ae793d756ddbb5b40262fb8)
to the erofs fixes branch the same day.
With the patch the kernel mounts and reads that image 1,500 times without a report. Without it the report comes in
one of the first three times.

**Two unfixed bugs in ufs, on the same Linux.** The first is in the superblock.
Mounting an image whose superblock calls itself 512 or 1,024 bytes long ends in a
kernel oops, a NULL dereference. [One run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52450874849/job/162256405671)
had four seeds of 4 hours each and 4,229,624 inputs, and all four seeds met it. With
[the patch](https://lore.kernel.org/all/20261231070407.1549962-1-noiroao@gmail.com/)
the mount is refused.

The second is in the lookup of a name. In a directory that claims 2^48 bytes, one
lookup still ran 60 seconds after SIGKILL. [A seed of 60 seconds](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52445200797)
found it. With [the patch](https://lore.kernel.org/all/20261231070413.1550085-1-noiroao@gmail.com/)
the lookup ends at once with an error. Both patches were sent on 31 December 2026.

**Five bugs in current lwIP.** [One run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52389663011) on commit
[`af676ca4fc19`](https://github.com/lwip-tcpip/lwip/commit/af676ca4fc19) had three
seeds of 4 hours each and 60,362,752 inputs. It kept 22 crashes at 8 places in the
code, and they come from five bugs. Four have no public report, and one has been
open since 2019. The maintainers got the cause and a patch for each on
30 December 2026. The details are held back here because the bugs are not mended
yet.

**Where nothing was found.** On the same Linux, each row is campaigns that ended
without a crash or a hang, one processor each and always rewinding. All the runs
on current code were made on earlier commits of this repository, which their pages
name.

| What reads the disk | Seeds | Inputs | Hours | Edges reached, of all | Run |
| --- | ---: | ---: | ---: | ---: | --- |
| squashfs | 3 | 8,656,336 | 12.9 | 533 to 535 of 959 | [one](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52397190706), [two](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52412997480) |
| iso9660 | 1 | 13,887,837 | 4.0 | 447 of 762 | [one](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52440544536) |
| Partition tables | 1 | 7,050,051 | 4.0 | 807 of 1,299 | the same |

## Run it

In a fork with Actions enabled:

```sh
gh workflow run rewind.yml -R YOU/virtax-rewind -f proof=fuzz -f host=ubuntu-26.04 -f filter="linux seed=2 seconds=300"
```

Or choose the proof `fuzz` under **Actions → Rewind → Run workflow**. Its `filter`
says what of: `first` and `seeds` are the planted bug, `lwip` and `linux` the two
targets, with the words explained in [fuzz-lwip.sh](rewind-ci/fuzz-lwip.sh) and
[fuzz-linux.sh](rewind-ci/fuzz-linux.sh), as in `linux seed=2 seconds=300`. The
inputs that crash or hang a target are stored encrypted.
