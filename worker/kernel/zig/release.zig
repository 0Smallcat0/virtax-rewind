const std = @import("std");

const kernel = @import("kernel.zig");
const Away = @import("Away.zig");
const Chain = @import("Chain.zig");
const Memory = @import("Memory.zig");
const Region = @import("Region.zig");

/// Gives back the own layer's pages of one group of the region, from `next`
/// to `to` (one bucket's), under that bucket: each run of pages given back
/// is unmapped once. How many were given back. Leaves `next` where the own
/// layer has something again, `to` or later, looked up under the bucket too,
/// which keeps the chain and its layers (freeze.waitForFaults). What a writer
/// lays into a group already passed is its own again, as it always was.
fn releaseGroup(region: *Region, next: *u64, to: u64) u64 {
    const from = next.*;
    next.* = to;
    const bucket = Region.bucketOf(from);
    kernel.lock.holdBucket(region.table, bucket);
    defer kernel.lock.releaseBucket(region.table, bucket);
    const own = @atomicLoad(*Chain, &region.chain, .acquire).top();
    if (own.is != .own) return 0;
    var released: u64 = 0;
    var run_from: u64 = from;
    var run_length: u64 = 0;
    var index = from;
    while (true) : (index += 1) {
        if (!kernel.store.next(own.store, &index)) {
            next.* = std.math.maxInt(u64);
            break;
        }
        if (index >= to) {
            next.* = index;
            break;
        }
        const away = kernel.store.slot(own.store, index) != 0;
        const page = kernel.store.take(own.store, index);
        if (page == null and !away) continue;
        region.markReleased(index);
        if (run_length != 0 and index != run_from + run_length) {
            region.zap(run_from, run_length);
            run_length = 0;
        }
        if (run_length == 0) run_from = index;
        run_length += 1;
        if (page) |taken| kernel.page.put(taken);
        released += 1;
    }
    if (run_length != 0) region.zap(run_from, run_length);
    return released;
}

/// Gives back the pages of the memory from page `first` on, `count` of them
/// (their sum checked by the caller), region by region and only where a
/// region is: a group of pages at a time under its bucket, the processor
/// given up between groups, with no bucket held. It goes from one page the own
/// layer has to the next, so it costs by those and not by the range.
export fn virtax_release(memory: *Memory, first: u64, count: u64) callconv(.c) u64 {
    const end = first +| count;
    var released: u64 = 0;
    var region = @atomicLoad(?*Region, &memory.regions, .acquire);
    while (region) |mapped| : (region = @atomicLoad(?*Region, &mapped.sibling, .acquire)) {
        const start = mapped.firstPage();
        const from = @max(first, start);
        const to = @min(end, start + mapped.pages);
        if (from >= to) continue;
        var index = from - start;
        const last = to - start;
        while (index < last) {
            const group_end = @min(last, (index | (Away.run_pages - 1)) + 1);
            released += releaseGroup(mapped, &index, group_end);
            kernel.page.resched();
        }
    }
    return released;
}
