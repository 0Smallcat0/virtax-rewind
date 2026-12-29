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
| Inputs a second, first 10 s | 916 (631 to 1,044) | 25 (21 to 26) |
| Inputs a second, whole run | 260 (251 to 415) | 18 (16 to 19) |
| The first 10 s without the hangs | 974 (716 to 1,065) | 25 (23 to 26) |
| The whole run without the hangs | 263 (256 to 420) | 18 (16 to 20) |
| Inputs | 311,431 (300,690 to 497,844) | 281,779 (251,661 to 311,944) |
| Of these hung | 84 (48 to 123) | 68 (45 to 79) |
| Seconds waited for them | 17 (10 to 25) | 68 (45 to 79) |
| Pages written by an input | 605 (556 to 651) | – |
| Edges reached | 456 (452 to 461) | 459 (457 to 463) |

| Rewinding against starting, each seed on its own runner | Times as many inputs a second |
| --- | ---: |
| The whole run | 16.0 (14.2 to 21.3) |
| The whole run without the hangs | 16.3 (14.5 to 21.5) |

Each seed's ratio is counted from the `executions` and `seconds` in its
`campaign.csv`, in the second row less `hangs` and `hung_seconds`. The median is
taken of the five ratios.

| One input of the middle seed, µs | Rewind in place | A machine started |
| --- | ---: | ---: |
| Choosing the input | 1 | 2 |
| The way back | 1,203 | 2,795 |
| The guest runs the input | 2,390 | 23,425 |
| Its page faults, by the host | 255 | 13,918 |
| Reading what it reached | 1 | 2 |
| Taking the old machine down | 0 | 16,251 |
| Judging what it did | 3 | 6 |
| Together | 3,853 | 56,399 |
| Measured: the whole run, by input | 3,853 | 56,401 |
| Not accounted for | 0.6 | 1.6 |

| Until the first bug, seed | 1 | 2 | 3 | 4 | 5 |
| --- | ---: |---: |---: |---: |---: |
| Rewind in place | 7.2 s | 0.13 s | 2.4 s | 15.1 s | 1.0 s |
| A machine started | 5.5 min | 1.2 s | 1.7 min | 7.5 min | 54.3 s |

| Fix | Its words | Rewind in place: seeds | after | A machine started: seeds | after |
| --- | --- | ---: | ---: |---: | ---: |
| [`3d2f0cb66c90`](https://github.com/torvalds/linux/commit/3d2f0cb66c90) | Squashfs: check block offset is not negative | 5 | 2.4 s (0.13 s to 31.5 s) | 5 | 1.7 min (1.2 s to 15.2 min) |
| [`be383effaee3`](https://github.com/torvalds/linux/commit/be383effaee3) | Squashfs: check the inode number is not the invalid value of zero | 5 | 7.6 s (1.3 s to 77.5 s) | 5 | 5.8 min (56.3 s to 47.5 min) |
| [`984ed0567f5d`](https://github.com/torvalds/linux/commit/984ed0567f5d) | Squashfs: fix variable overflow triggered by sysbot | 5 | 24.6 s (6.1 s to 2.0 min) | 5 | 12.1 min (4.1 min to 50.9 min) |
| [`6b847d65f5b0`](https://github.com/torvalds/linux/commit/6b847d65f5b0) | Squashfs: check metadata block offset is within range | 5 | 1.7 min (54.1 s to 11.1 min) | 4 | 45.5 min (40.2 min to 49.9 min) |

| Crashes tried again from a fresh guest | Of this table, came again | All others that did not |
| --- | ---: | ---: |
| Rewind in place | 20 of 20 | 0 |
| A machine started | 19 of 19 | 0 |

A crash is put down to a fix only when that fix alone, on top of 6.6, [makes the
same input run to its end](rewind-ci/fuzz/attribute.py).

All of it is [one run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52477205809),
with its [raw files and recordings](results/fuzz-linux-52477205809): seeds 1 to 5,
each on a runner of its own (three AMD EPYC, two Intel Xeon), first 20 minutes
with the rewind, then up to 16,000 seconds with machines started, for no more
inputs than the rewind had run. The rate falls during a run both ways, and more
with the rewind. So the first 10 seconds flatter it, and the whole run is the
one to quote: 16.0 times as many inputs a second.

With seed 1 [CVE-2024-26982](https://nvd.nist.gov/vuln/detail/CVE-2024-26982)
(`be383effaee3`) is found at input 7,166 both ways: after 7.2 s with the rewind
([recording](results/fuzz-linux-52477205809/seed-1/linux-release-rewind-1.cast))
and after 329.0 s with a machine started for each input
([recording](results/fuzz-linux-52477205809/seed-1/linux-release-start-1.cast)).

## The same with lwIP

lwIP 2.2.1 runs [without an operating system](rewind-ci/fuzz/lwip/lwip.c), as a
device on two networks with its servers and clients up, and an input is the
frames that arrive. It began with [ordinary
conversations](rewind-ci/fuzz/lwip/seeds.py) and the samples lwIP has for its own
fuzzer. Checksums are not looked at, as a card that has checked them would have
it.

| Median (lowest to highest) of the seeds | Rewind in place | A machine started |
| --- | ---: | ---: |
| Inputs a second, first 10 s | 2,532 (2,205 to 3,096) | 66 (60 to 67) |
| Inputs a second, whole run | 2,251 (1,988 to 2,752) | 60 (56 to 63) |
| The first 10 s without the hangs | 2,532 (2,205 to 3,096) | 66 (60 to 67) |
| The whole run without the hangs | 2,251 (1,988 to 2,752) | 60 (56 to 63) |
| Inputs | 1,350,539 (1,192,625 to 1,651,491) | 1,025,846 (945,868 to 1,072,000) |
| Of these hung | 0 (0 to 0) | 0 (0 to 0) |
| Seconds waited for them | 0 (0 to 0) | 0 (0 to 0) |
| Pages written by an input | 61 (61 to 63) | – |
| Edges reached | 3,693 (3,617 to 3,772) | 3,639 (3,584 to 3,711) |

| Rewinding against starting, each seed on its own runner | Times as many inputs a second |
| --- | ---: |
| The whole run | 37.0 (35.5 to 45.6) |
| The whole run without the hangs | 37.0 (35.5 to 45.6) |

| One input of the middle seed, µs | Rewind in place | A machine started |
| --- | ---: | ---: |
| Choosing the input | 5 | 17 |
| The way back | 92 | 991 |
| The guest runs the input | 331 | 1,543 |
| Its page faults, by the host | 0 | 2,097 |
| Reading what it reached | 1 | 2 |
| Taking the old machine down | 0 | 11,899 |
| Judging what it did | 15 | 21 |
| Together | 444 | 16,570 |
| Measured: the whole run, by input | 444 | 16,572 |
| Not accounted for | 0.3 | 1.4 |

| Until the first bug, seed | 1 | 2 | 3 | 4 | 5 |
| --- | ---: |---: |---: |---: |---: |
| Rewind in place | 0.23 s | 0.27 s | 0.60 s | 0.03 s | 0.17 s |
| A machine started | 11.8 s | 10.9 s | 27.3 s | 1.3 s | 8.1 s |

| Fix | Its words | Rewind in place: seeds | after | A machine started: seeds | after |
| --- | --- | ---: | ---: |---: | ---: |
| [`dc08cf7e7144`](https://github.com/lwip-tcpip/lwip/commit/dc08cf7e7144) | etharp: restore missing etharp_input length check | 5 | 0.28 s (0.14 s to 1.4 s) | 5 | 14.6 s (7.3 s to 58.8 s) |
| [`d5523bbfd1c4`](https://github.com/lwip-tcpip/lwip/commit/d5523bbfd1c4) | ip4: Add length check in ip4_input | 5 | 0.28 s (0.17 s to 1.3 s) | 5 | 15.0 s (9.1 s to 57.4 s) |
| [`3d896ba0a37f`](https://github.com/lwip-tcpip/lwip/commit/3d896ba0a37f) | tcp_in: Add bounds check for next option byte | 5 | 0.51 s (0.03 s to 1.1 s) | 5 | 21.6 s (1.3 s to 55.6 s) |
| [`b079393117b9`](https://github.com/lwip-tcpip/lwip/commit/b079393117b9) | ip6: Add length check in ip6_input | 5 | 0.74 s (0.66 s to 1.00 s) | 5 | 39.1 s (28.2 s to 43.0 s) |
| [`ab2f69c7d898`](https://github.com/lwip-tcpip/lwip/commit/ab2f69c7d898) | mdns: Fix copying of invalid search result domains | 5 | 1.4 s (0.23 s to 3.5 s) | 5 | 58.4 s (11.8 s to 2.5 min) |
| [`102f8ffb151e`](https://github.com/lwip-tcpip/lwip/commit/102f8ffb151e) | ip4: Verify packet len before reading UDP header | 5 | 4.4 s (1.5 s to 8.8 s) | 5 | 3.1 min (77.7 s to 7.2 min) |
| [`3b94c1abb752`](https://github.com/lwip-tcpip/lwip/commit/3b94c1abb752) | tcp: fix receiving out-of-window segment with TCP_QUEUE_OOSEQ==1 | 5 | 8.0 s (2.2 s to 38.0 s) | 5 | 5.2 min (1.8 min to 25.0 min) |
| [`0a65e654943c`](https://github.com/lwip-tcpip/lwip/commit/0a65e654943c) | nd6: Parse options instead of only using first | 5 | 21.3 s (12.7 s to 43.1 s) | 5 | 15.6 min (8.4 min to 29.1 min) |
| [`315de84e7924`](https://github.com/lwip-tcpip/lwip/commit/315de84e7924) | netbiosns: fix netbiosns_name_decode reading oob of the receive buffer | 4 | 5.4 min (89.1 s to 7.5 min) | 2 | 93.7 min (56.4 min to 130.9 min) |
| [`91036878c158`](https://github.com/lwip-tcpip/lwip/commit/91036878c158) | ip6: Add length check for extension options | 1 | 1.9 min | 1 | 91.3 min |
| [`e98415014aca`](https://github.com/lwip-tcpip/lwip/commit/e98415014aca) | snmp: bound pbuf-stream copy by the bytes after the pbuf offset | 1 | 9.8 min | 0 |  |

| Crashes tried again from a fresh guest | Of this table, came again | All others that did not |
| --- | ---: | ---: |
| Rewind in place | 46 of 46 | 0 |
| A machine started | 43 of 43 | 0 |

Again [one run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52477200748)
([raw files](results/fuzz-lwip-52477200748)): seeds 1 to 5, each on a runner of
its own (four AMD EPYC, one Intel Xeon), 600 seconds with the rewind, then up to
17,000 with machines started, for no more inputs. `e98415014aca` is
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
- [One run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52440815600)
  gave 2,000 inputs each to a guest that had been rewound and to a machine
  started for it. None differs in the guest's answer or in the count of any
  edge, with lwIP and with Linux 6.6, and with lwIP in no byte of memory either
  but the two pages where Virtax tells a started machine who it is. Linux keeps
  the time in its memory, so that is not compared there.
- A Linux guest is not the same to the last count for ever. With seed 5 all four
  bugs were found at the same inputs both ways, the last at 55,644; with seed 2
  the two ways had parted before input 16,666. So a bug found late may be found
  at another input the other way, or not within the time, as one of seed 4.
- [A planted bug](rewind-ci/fuzz/planted.c), only to test the fuzzer itself,
  behind four conditions one inside the other, and only in a program that no
  earlier input has changed. Five seeds of
  [one run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52466304571):

| | Found by | After |
| --- | ---: | ---: |
| Rewind in place | 5 of 5 | 4.5 to 37.7 s |
| A machine started, seed 2 to the same input | 1 of 1 | 475.6 s, 4.5 s with rewinds |
| Never going back | 5 of 5 | 0.1 to 3.6 s, among 6,025 to 12,532 false crashes in 10 s |
| Rewind when needed, without looking at the edges | 0 of 5 | 10 s each |

## Mainline, and what was not found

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

The same fuzzer went on to
[mainline of Linux](https://github.com/torvalds/linux/commit/ec4bfec84a86). Each
row is campaigns that ended without a crash or a hang, one processor each and
always rewinding.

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
