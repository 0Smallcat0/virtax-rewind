use virtax_host_module::{Control, MemoryLayerName, NoSuchLayer, PAGE, Pages, Region, Under};
use virtax_machine::Bytes;

use crate::away::{File, put_away, stop_putting_away};
use crate::common::{
    Base, base_page, forgotten, freeze, frozen_layer, layer, mapped, own, pages, removed,
};
use crate::mapping::Mapping;

/// Numbers that look random and are the same in every run.
struct Chance(u64);

impl Chance {
    fn below(&mut self, end: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % end
    }
}

/// What a page reads as, whole: as the layer under everything has it, or as
/// nothing past that layer's end, with the byte last written into it.
fn page_of(index: u64, base: u64, byte: Option<u8>) -> Vec<u8> {
    let mut page = if index < base {
        base_page(index)
    } else {
        vec![0; PAGE as usize]
    };
    if let Some(byte) = byte {
        page[100] = byte;
    }
    page
}

/// Every page as the mapping shows it and as the module's own read tells it.
fn holds(control: &Control, region: &Region, mapping: &Mapping, base: u64, wanted: &[Option<u8>]) {
    let size = wanted.len() as u64 * PAGE;
    let mut read = vec![0xeeu8; usize::try_from(size).unwrap()];
    let zeros = control
        .read(
            &region.name,
            Pages {
                from: Bytes(0),
                size: Bytes(size),
            },
            &mut read,
        )
        .unwrap()
        .unwrap();
    for (from, count) in pages(&zeros) {
        for index in from..from + count {
            let at = usize::try_from(index * PAGE).unwrap();
            read[at..at + PAGE as usize].fill(0);
        }
    }
    for (index, (byte, read)) in (0..).zip(wanted.iter().zip(read.chunks(PAGE as usize))) {
        let page = page_of(index, base, *byte);
        assert!(mapping.page(index) == page, "page {index} as mapped");
        assert!(read == page, "page {index} as read");
    }
}

struct Point {
    layer: MemoryLayerName,
    under: Vec<MemoryLayerName>,
    pages: Vec<Option<u8>>,
}

fn names(region: &Region) -> Vec<MemoryLayerName> {
    region
        .chain
        .under
        .iter()
        .map(|under| match under {
            Under::Shared(layer) | Under::Provided(layer) => layer.clone(),
        })
        .collect()
}

fn write_some(chance: &mut Chance, mapping: &Mapping, now: &mut [Option<u8>], count: u64) {
    for _ in 0..count {
        let index = chance.below(now.len() as u64);
        let byte = chance.below(255) as u8 + 1;
        mapping.write(index, byte);
        now[usize::try_from(index).unwrap()] = Some(byte);
    }
}

/// Five points of one region, then jumps to one of them after the other in no
/// order, with writes between, and points taken after some of the jumps. After
/// each jump every page is the point's; at the end every point still gives a
/// new region its own pages.
fn jumps(control: &Control, label: &str, size: u64, writes: u64, count: u64) {
    const BASE: u64 = 40;
    let run = std::process::id();
    let mut chance = Chance(0x9e37_79b9_7f4a_7c15);
    let base = Base::imported(control, label, BASE);
    let (mut region, mapping) = mapped(
        control,
        size,
        std::slice::from_ref(&base.layer),
        &format!("{label}-{run}"),
    );
    let mut now = vec![None; usize::try_from(size).unwrap()];
    let mut points = Vec::new();
    let point = |region: &mut Region, now: &[Option<u8>]| {
        *region = freeze(control, region);
        Point {
            layer: frozen_layer(region),
            under: names(region),
            pages: now.to_vec(),
        }
    };
    for _ in 0..5 {
        write_some(&mut chance, &mapping, &mut now, writes);
        points.push(point(&mut region, &now));
    }
    let mut laid = 0;
    for jump in 0..count {
        write_some(&mut chance, &mapping, &mut now, writes / 4);
        // Read pages are mapped from the layers under the own, and must not
        // stay so once the point has others.
        for _ in 0..writes {
            let index = chance.below(size);
            assert_eq!(
                mapping.page(index),
                page_of(index, BASE, now[usize::try_from(index).unwrap()])
            );
        }
        let to = &points[usize::try_from(chance.below(points.len() as u64)).unwrap()];
        assert_eq!(mapping.memory.can_go_back(&to.layer).unwrap(), Ok(()));
        laid += mapping.memory.back(&to.layer).unwrap().unwrap();
        now.clone_from(&to.pages);
        holds(control, &region, &mapping, BASE, &now);
        if jump % (count / 4) == 1 {
            write_some(&mut chance, &mapping, &mut now, writes / 8);
            points.push(point(&mut region, &now));
        }
    }
    let made: Vec<_> = points
        .iter()
        .enumerate()
        .map(|(which, point)| {
            let name = format!("{label}-of-{which}-{run}");
            let made = mapped(control, size, &point.under, &name);
            holds(control, &made.0, &made.1, BASE, &point.pages);
            made
        })
        .collect();
    println!(
        "virtax-try: {count} jumps between {} points, {laid} pages put back",
        points.len()
    );
    removed(control, made);
    removed(control, vec![(region, mapping)]);
    forgotten(control, points.iter().rev().map(|point| &point.layer));
    base.forgotten(control);
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn a_region_goes_back_to_any_point_and_forward_again_and_every_point_stays_whole() {
    let control = crate::common::open().unwrap();
    jumps(&control, "back-any", 1000, 200, 400);
}

/// The same with more pages than the module may keep in memory: what it puts
/// back comes from where the pages were put away.
#[test]
#[ignore = "needs root and the host module loaded"]
fn a_region_goes_back_to_points_whose_pages_are_put_away() {
    let control = crate::common::open().unwrap();
    let file = File::made("back", 256 << 20);
    let _away = put_away(&control, &file, 8 << 20);
    jumps(&control, "back-away", 6000, 3000, 24);
    stop_putting_away(&control);
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn going_back_gives_the_pages_only_the_own_layer_has_back() {
    let run = std::process::id();
    let control = crate::common::open().unwrap();
    let (region, mapping) = mapped(&control, 256, &[], &format!("back-own-{run}"));
    mapping.write(3, 1);
    let first = freeze(&control, &region);
    mapping.write(70, 2);
    let second = freeze(&control, &first);
    for index in 100..200 {
        mapping.write(index, 3);
    }
    let own = &second.chain.own;
    let (before, last) = (frozen_layer(&first), frozen_layer(&second));
    let held = |of| pages(&control.holds(of).unwrap().unwrap());
    assert_eq!(held(own), vec![(100, 100)]);
    assert_eq!(
        mapping.memory.back(&last).unwrap(),
        Ok(100),
        "to the last point"
    );
    assert_eq!(held(own), vec![]);
    mapping.write(150, 4);
    assert_eq!(mapping.memory.back(&before).unwrap(), Ok(2));
    assert_eq!(
        held(own),
        vec![(70, 1)],
        "to the one before it, only what the layer between has is held"
    );
    assert_eq!(held(&last), vec![(70, 1)]);
    assert_eq!(mapping.page(3)[100], 1);
    assert_eq!(mapping.page(70), vec![0; PAGE as usize]);
    assert_eq!(mapping.memory.back(&last).unwrap(), Ok(1));
    assert_eq!(held(own), vec![]);
    assert_eq!(mapping.page(70)[100], 2, "and forward again");
    removed(&control, vec![(region, mapping)]);
    forgotten(&control, [&last, &before]);
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn layers_merged_over_a_point_are_gone_back_past_and_one_merged_itself_is_refused() {
    let run = std::process::id();
    let control = crate::common::open().unwrap();
    let (mut region, mapping) = mapped(&control, 64, &[], &format!("back-merged-{run}"));
    let mut frozen = Vec::new();
    for byte in 1..=4u8 {
        mapping.write(5, byte);
        mapping.write(10 + u64::from(byte), byte);
        region = freeze(&control, &region);
        frozen.push(frozen_layer(&region));
    }
    let merge = |layers: &[MemoryLayerName], name: &str| {
        let merged = layer(&format!("{name}-{run}"));
        control
            .merge(&region.name, layers, &merged)
            .unwrap()
            .unwrap();
        merged
    };
    let over = merge(&frozen[2..4], "back-over");
    assert_eq!(mapping.memory.back(&frozen[1]).unwrap(), Ok(3));
    assert_eq!(mapping.page(5)[100], 2);
    assert_eq!(mapping.page(12)[100], 2);
    assert_eq!(mapping.page(13)[100], 0);
    assert_eq!(mapping.page(14)[100], 0);
    let under = merge(&frozen[0..2], "back-under");
    for gone in [&frozen[1], &frozen[2], &region.chain.own, &own()] {
        let refused = Err(NoSuchLayer {
            layer: gone.clone(),
        });
        assert_eq!(mapping.memory.can_go_back(gone).unwrap(), refused);
        assert_eq!(mapping.memory.back(gone).unwrap(), refused.map(|()| 0));
    }
    assert_eq!(mapping.page(5)[100], 2, "a refusal changes nothing");
    assert_eq!(mapping.memory.back(&under).unwrap(), Ok(3));
    assert_eq!(mapping.page(5)[100], 2);
    assert_eq!(mapping.memory.back(&over).unwrap(), Ok(3));
    assert_eq!(mapping.page(5)[100], 4);
    assert_eq!(mapping.page(13)[100], 3);
    removed(&control, vec![(region, mapping)]);
    forgotten(&control, [&over, &under]);
    forgotten(&control, frozen.iter().rev());
}

/// As a machine with many points goes back to an early one: every point wrote a
/// little, and one of them a lot. It prints how long that takes, past two
/// layers and past fifty.
#[test]
#[ignore = "needs root and the host module loaded"]
fn going_back_past_many_layers_reads_as_the_point() {
    const PAGES: u64 = 40_000;
    let run = std::process::id();
    let control = crate::common::open().unwrap();
    let mut took = Vec::new();
    for over in [2u64, 50] {
        let name = format!("back-past-{over}-{run}");
        let (mut region, mapping) = mapped(&control, PAGES, &[], &name);
        mapping.write(7, 1);
        region = freeze(&control, &region);
        let point = frozen_layer(&region);
        let mut frozen = vec![point.clone()];
        for index in (0..PAGES).step_by(2) {
            mapping.write(index, 2);
        }
        for layer in 0..over {
            for index in 0..32 {
                mapping.write((layer * 977 + index * 1009) % PAGES, 3);
            }
            region = freeze(&control, &region);
            frozen.push(frozen_layer(&region));
        }
        let start = std::time::Instant::now();
        let laid = mapping.memory.back(&point).unwrap().unwrap();
        let time = start.elapsed();
        assert!(laid >= PAGES / 2, "{laid} pages");
        for index in 0..PAGES {
            let byte = if index == 7 { 1 } else { 0 };
            assert_eq!(mapping.page(index)[100], byte, "page {index}");
        }
        println!("virtax-try: back past {over} layers, {laid} pages in {time:?}");
        took.push(time);
        removed(&control, vec![(region, mapping)]);
        forgotten(&control, frozen.iter().rev());
    }
    println!(
        "virtax-try: past fifty layers it takes {:.1} times as long as past two",
        took[1].as_secs_f64() / took[0].as_secs_f64()
    );
}

/// Bytes the host has in use that belong to no program and to no file, and
/// those of them its allocator of small pieces cannot give back.
fn in_the_kernel() -> (i64, i64) {
    let told = std::fs::read_to_string("/proc/meminfo").unwrap();
    let of = |name: &str| {
        let line = told.lines().find(|line| line.starts_with(name)).unwrap();
        line.split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<i64>()
            .unwrap()
            * 1024
    };
    let known = [
        "MemFree:",
        "Buffers:",
        "Cached:",
        "AnonPages:",
        "SReclaimable:",
    ];
    let others = of("MemTotal:") - known.map(of).iter().sum::<i64>();
    (others, of("SUnreclaim:"))
}

/// A million times back, between two points: pages are laid, laid over and
/// given back each time. A page kept by every twentieth, or eight bytes by
/// each, would be seen: what else the host has in use moves by less.
#[test]
#[ignore = "needs root and the host module loaded"]
fn a_million_times_back_keep_no_memory_of_the_host() {
    const TIMES: u64 = 1_000_000;
    const PAGES_MOST: i64 = 40 << 20;
    const PIECES_MOST: i64 = 6 << 20;
    let run = std::process::id();
    let control = crate::common::open().unwrap();
    let (region, mapping) = mapped(&control, 64, &[], &format!("back-million-{run}"));
    mapping.write(5, 1);
    let region = freeze(&control, &region);
    let first = frozen_layer(&region);
    mapping.write(5, 2);
    mapping.write(6, 2);
    let region = freeze(&control, &region);
    let second = frozen_layer(&region);
    let went = |times: u64| {
        for _ in 0..times / 4 {
            for (to, changed) in [(&first, 3), (&first, 2), (&second, 2), (&second, 0)] {
                if changed == 3 {
                    mapping.write(5, 3);
                    mapping.write(20, 3);
                }
                assert_eq!(mapping.memory.back(to).unwrap(), Ok(changed));
            }
        }
    };
    went(TIMES / 50);
    let before = in_the_kernel();
    for part in 1..=20 {
        went(TIMES / 20);
        let now = in_the_kernel();
        let more = (now.0 - before.0, now.1 - before.1);
        println!(
            "virtax-try: {} times back: {} KiB more in the kernel, {} KiB of it in small pieces",
            part * TIMES / 20,
            more.0 / 1024,
            more.1 / 1024
        );
        assert!(more.0 < PAGES_MOST, "pages are kept: {} bytes", more.0);
        assert!(
            more.1 < PIECES_MOST,
            "small pieces are kept: {} bytes",
            more.1
        );
    }
    assert_eq!(mapping.page(5)[100], 2);
    removed(&control, vec![(region, mapping)]);
    forgotten(&control, [&second, &first]);
}
