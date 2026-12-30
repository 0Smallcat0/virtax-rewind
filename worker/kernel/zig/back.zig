const std = @import("std");

const abi = @import("abi.zig");
const kernel = @import("kernel.zig");
const Away = @import("Away.zig");
const Chain = @import("Chain.zig");
const Layer = @import("Layer.zig");
const Memory = @import("Memory.zig");
const Region = @import("Region.zig");

const E = kernel.E;

const Error = Layer.Error || error{NoSuchLayer};

/// Where the layer named lies in `chain`, under its own layer; null when it
/// is not there, or when a layer over it is read from a file, whose store
/// does not say every page the layer has.
fn placeOf(chain: *const Chain, name: *const abi.Name) ?u32 {
    var level = chain.depth - 1;
    while (level > 0) {
        level -= 1;
        const layer = chain.layers[level];
        if (std.mem.eql(u8, &layer.name, name)) return level;
        if (layer.origin == .file) return null;
    }
    return null;
}

/// Whether the layer has the page, in memory or put away.
fn has(layer: *const Layer, index: u64) bool {
    var entry: u64 = 0;
    if (kernel.store.look(layer.store, index, &entry) != null) return true;
    return Away.slotOf(entry) != 0;
}

/// What layers have of one group of pages, a bit for each page of it.
const Held = struct {
    /// The pages one of them has an entry for.
    any: u64 = 0,
    /// Those that one other than the last of them has.
    frozen: u64 = 0,
    /// The first page after the group one of them has an entry for; the
    /// largest number when none has.
    beyond: u64 = std.math.maxInt(u64),
};

/// What `layers` have of the pages from `from` to `to`, all of one group. It
/// asks each layer once, and once more for each page the layer has: a machine
/// that goes back past many layers has most of its pages in few of them.
fn heldBy(layers: []const *Layer, from: u64, to: u64) Held {
    comptime std.debug.assert(Away.run_pages <= 64);
    var held: Held = .{};
    for (layers, 1..) |layer, place| {
        var at = from;
        while (kernel.store.next(layer.store, &at)) : (at += 1) {
            if (at >= to) {
                held.beyond = @min(held.beyond, at);
                break;
            }
            const bit = @as(u64, 1) << @intCast(at % Away.run_pages);
            held.any |= bit;
            if (place != layers.len and has(layer, at)) held.frozen |= bit;
        }
    }
    return held;
}

/// Lays into the own layer, in place of what it has there, what the layers
/// up to `depth` read as at `index`: a copy of the page, since the region
/// writes into its own layer's pages, or the zero page when they have none.
fn lay(chain: *const Chain, index: u64, depth: u32) Layer.Error!void {
    const zero = kernel.page.zero();
    const under = (try chain.below(index, depth)) orelse zero;
    const page = if (under == zero) zero else kernel.page.new() orelse return error.OutOfMemory;
    if (page != zero) kernel.page.copy(page, under);
    if (kernel.store.set(chain.top().store, index, page) != 0) {
        if (page != zero) kernel.page.put(page);
        return error.OutOfMemory;
    }
}

/// Makes the pages of one group of the region, from `next` to `to` (one
/// bucket's), read as the layer named and those under it have them, under
/// that bucket. A page only the own layer has over it is given back, as
/// virtax_release gives it back. One that a frozen layer over it has is laid
/// into the own layer, so that no layer is changed or taken out and whoever
/// was started from a later one, or goes back to a later one, reads it whole.
/// Leaves `next` where a layer over it has something again, `to` or later.
fn backGroup(region: *Region, name: *const abi.Name, next: *u64, to: u64, changed: *u64) Error!void {
    const bucket = Region.bucketOf(next.*);
    kernel.lock.holdBucket(region.table, bucket);
    defer kernel.lock.releaseBucket(region.table, bucket);
    const chain = @atomicLoad(*Chain, &region.chain, .acquire);
    const place = placeOf(chain, name) orelse return error.NoSuchLayer;
    const over = chain.layers[place + 1 .. chain.depth];
    const own = chain.top();
    var run_from: u64 = next.*;
    var run_length: u64 = 0;
    // Before the bucket is released, also when a page fails: what was laid
    // before it is seen by whoever faults next.
    defer if (run_length != 0) region.zap(run_from, run_length);
    const held = heldBy(over, next.*, to);
    const first = next.* - next.* % Away.run_pages;
    var left = held.any;
    while (left != 0) : (left &= left - 1) {
        const index = first + @ctz(left);
        if (held.frozen & (left & -%left) != 0) {
            try lay(chain, index, place + 1);
            region.markWritten(index);
        } else {
            const page = kernel.store.take(own.store, index);
            region.markReleased(index);
            if (page) |taken| kernel.page.put(taken);
        }
        if (run_length != 0 and index != run_from + run_length) {
            region.zap(run_from, run_length);
            run_length = 0;
        }
        if (run_length == 0) run_from = index;
        run_length += 1;
        changed.* += 1;
    }
    next.* = held.beyond;
}

/// Whether the region has the layer named under its own, looked up under a
/// bucket, which keeps the chain and its layers (freeze.waitForFaults).
fn lies(region: *Region, name: *const abi.Name) bool {
    kernel.lock.holdBucket(region.table, 0);
    defer kernel.lock.releaseBucket(region.table, 0);
    return placeOf(@atomicLoad(*Chain, &region.chain, .acquire), name) != null;
}

fn goBack(region: *Region, name: *const abi.Name, changed: *u64) c_int {
    var index: u64 = 0;
    while (index < region.pages) {
        // A page laid may take one more to bring the page under it back.
        if (Away.limited()) {
            const room = Away.handInRoom(2 * Away.run_pages);
            if (room != 0) return room;
        }
        const group_end = @min(region.pages, (index | (Away.run_pages - 1)) + 1);
        backGroup(region, name, &index, group_end, changed) catch |failure| return switch (failure) {
            error.NoSuchLayer => 1,
            error.OutOfMemory => -E.NOMEM,
            error.Unreadable => -E.IO,
        };
        kernel.page.resched();
    }
    if (Away.limited()) Away.nudge();
    return 0;
}

/// Makes the region of the memory that has the layer named under its own
/// read as it did when that layer was frozen: `changed` pages of it were
/// given back or laid into the own layer. 1 when no region has it there, with
/// nothing changed. With `look` it only says whether one has. It goes by the
/// pages the layers over it have, not by the region's size. Called again
/// after a failure, or for nothing, it gives the same bytes: it is for the
/// caller to keep the machine still, and the layer in the chain, meanwhile.
export fn virtax_back(memory: *Memory, name: *const abi.Name, look: bool, changed: *u64) callconv(.c) c_int {
    var region = @atomicLoad(?*Region, &memory.regions, .acquire);
    while (region) |mapped| : (region = @atomicLoad(?*Region, &mapped.sibling, .acquire)) {
        if (!lies(mapped, name)) continue;
        return if (look) 0 else goBack(mapped, name, changed);
    }
    return 1;
}
