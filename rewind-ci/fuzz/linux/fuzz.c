// SPDX-License-Identifier: GPL-2.0
/*
 * The Linux guest's side of the fuzzer, built into the kernel (the host's is
 * worker/vmm/src/vm/rewind/fuzz.rs, and rewind-ci/fuzz/kit.c is the same for
 * a target without an operating system).
 *
 * An input is the contents of a disk. The kernel mounts it, walks what it
 * finds and says so, or looks for its partitions (FUZZ_PARTITIONS). Nothing is
 * unmounted, freed or closed after that: the whole kernel goes back to where it
 * was before the input, and does so after a panic too.
 */
#include <linux/blkdev.h>
#include <linux/console.h>
#include <linux/cred.h>
#include <linux/delayed_call.h>
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/highmem.h>
#include <linux/init.h>
#include <linux/init_syscalls.h>
#include <linux/io.h>
#include <linux/kdebug.h>
#include <linux/kdev_t.h>
#include <linux/mount.h>
#include <linux/namei.h>
#include <linux/panic_notifier.h>
#include <linux/ptrace.h>
#include <linux/sizes.h>
#include <linux/stacktrace.h>
#include <linux/version.h>
#include <linux/xattr.h>
#include <uapi/linux/mount.h>

#define DOORBELL 0x5f0
#define MOST SZ_64K
#define DEPTH 16
/* Tables of partitions have a copy at the end of a disk, which is a larger one
 * for them: the input again and again. */
#ifdef FUZZ_PARTITIONS
#define TIMES 32
#else
#define TIMES 1
#endif

enum { RUNNING, DONE, CRASH };
#define PANIC 256

/* The three are the same in kit.c, but for the room for an input. */
struct fuzz_mail {
	u64 magic, order, most, report, counters, counters_size, places, places_size, watched, watched_size;
};
struct fuzz_order {
	u64 turn, length, unused[6];
	u8 input[MOST];
};
struct fuzz_report {
	u64 status, vector, error, rip, rsp, address, turn, depth;
	u64 trace[DEPTH];
	char words[64];
	u64 wrote;
};

/* The host looks for the first here. The command line keeps the page free. */
#define MAIL SZ_2M
static struct fuzz_mail *mail;
static struct fuzz_order order __aligned(PAGE_SIZE);
static struct fuzz_report report __aligned(PAGE_SIZE);

/* The counters the compiler put on the edges of the file system, and where
 * each edge is. The linker's script puts each kind in one piece. */
extern u8 __start___sancov_cntrs[], __stop___sancov_cntrs[];
extern unsigned long __start___sancov_pcs[], __stop___sancov_pcs[];
void __sanitizer_cov_8bit_counters_init(u8 *from, u8 *to);
void __sanitizer_cov_pcs_init(const unsigned long *from, const unsigned long *to);
void __asan_before_dynamic_init(const void *module);
void __asan_after_dynamic_init(void);
void __sanitizer_cov_8bit_counters_init(u8 *from, u8 *to) { }
void __sanitizer_cov_pcs_init(const unsigned long *from, const unsigned long *to) { }
/* What clang puts around the two in a file that has KASAN as well. */
void __asan_before_dynamic_init(const void *module) { }
void __asan_after_dynamic_init(void) { }

/* The disk is the input itself, zeros after it and in what is before it. */
static void fuzz_submit(struct bio *bio)
{
	struct bio_vec part;
	struct bvec_iter at;

	if (op_is_write(bio_op(bio))) {
		bio_io_error(bio);
		return;
	}
	bio_for_each_segment(part, bio, at) {
		loff_t from = (loff_t)at.bi_sector << SECTOR_SHIFT;
		void *into = bvec_kmap_local(&part);

		/* A bio goes by pages at most, and what is skipped ends at one. */
		if (from < FUZZ_SKIPPED)
			memset(into, 0, part.bv_len);
		else
			memcpy(into, order.input + (from - FUZZ_SKIPPED) % MOST, part.bv_len);
		kunmap_local(into);
	}
	bio_endio(bio);
}

static const struct block_device_operations fuzz_operations = {
	.owner = THIS_MODULE,
	.submit_bio = fuzz_submit,
};

static struct gendisk *fuzz_scanned;

static int __init fuzz_disk(void)
{
	int major = register_blkdev(0, "fuzz");
	struct gendisk *disk;
	int failed;

	if (major < 0)
		return major;
#if LINUX_VERSION_CODE >= KERNEL_VERSION(6, 9, 0)
	{
		struct queue_limits limits = {};

		disk = blk_alloc_disk(&limits, NUMA_NO_NODE);
	}
#else
	disk = blk_alloc_disk(NUMA_NO_NODE);
#endif
	if (IS_ERR_OR_NULL(disk))
		return -ENOMEM;
	disk->major = major;
	disk->minors = 1;
#ifdef FUZZ_PARTITIONS
	fuzz_scanned = disk;
#else
	disk->flags = GENHD_FL_NO_PART;
#endif
	disk->fops = &fuzz_operations;
	strscpy(disk->disk_name, "fuzz", sizeof(disk->disk_name));
	set_capacity(disk, (FUZZ_SKIPPED + TIMES * MOST) >> SECTOR_SHIFT);
	set_disk_ro(disk, true);
	failed = add_disk(disk);
	if (failed)
		return failed;
	return init_mknod("/disk", S_IFBLK | 0600, new_encode_dev(MKDEV(major, 0)));
}

#define NAMES 16
#define NAME 40
struct fuzz_names {
	struct dir_context context;
	unsigned int count;
	char name[NAMES][NAME];
};

static bool fuzz_name(struct dir_context *context, const char *name, int length, loff_t offset, u64 inode,
		      unsigned int type)
{
	struct fuzz_names *names = container_of(context, struct fuzz_names, context);

	if (length <= 0 || length >= NAME || (name[0] == '.' && length <= 2))
		return true;
	memcpy(names->name[names->count], name, length);
	names->name[names->count++][length] = 0;
	return names->count < NAMES;
}

static char attributes[1024], value[1024];
static u8 contents[SZ_16K];

static void __init fuzz_read(struct file *file, loff_t at)
{
	/* The kernel's own read() takes no other start. */
	if (at >= 0)
		kernel_read(file, contents, sizeof(contents), &at);
}

/* All a user does with a file that he may only read. */
static void __init fuzz_visit(const char *name, unsigned int depth)
{
	struct fuzz_names *names;
	struct inode *inode;
	struct kstat stat;
	struct path path;
	struct file *file;
	ssize_t length;

	if (kern_path(name, 0, &path))
		return;
	inode = d_inode(path.dentry);
	vfs_getattr(&path, &stat, STATX_BASIC_STATS, 0);
	length = vfs_listxattr(path.dentry, attributes, sizeof(attributes) - 1);
	for (ssize_t at = 0; at < length; at += strlen(attributes + at) + 1)
		vfs_getxattr(&nop_mnt_idmap, path.dentry, attributes + at, value, sizeof(value));
	if (S_ISLNK(inode->i_mode)) {
		DEFINE_DELAYED_CALL(done);
		const char *target = vfs_get_link(path.dentry, &done);

		if (!IS_ERR_OR_NULL(target))
			strscpy(value, target, sizeof(value));
		do_delayed_call(&done);
	}
	if (!S_ISREG(inode->i_mode) && !S_ISDIR(inode->i_mode))
		return;
	file = dentry_open(&path, O_RDONLY | O_LARGEFILE, current_cred());
	if (IS_ERR(file))
		return;
	if (S_ISREG(inode->i_mode)) {
		loff_t size = i_size_read(inode);

		fuzz_read(file, 0);
		fuzz_read(file, size / 2);
		fuzz_read(file, size - 1);
		vfs_llseek(file, 0, SEEK_DATA);
		vfs_llseek(file, 0, SEEK_HOLE);
		return;
	}
	names = kzalloc(sizeof(*names), GFP_KERNEL);
	if (!names)
		return;
	names->context.actor = fuzz_name;
	iterate_dir(file, &names->context);
	if (!depth)
		return;
	for (unsigned int i = 0; i <= names->count; i++) {
		/* The last is a name that is not there. */
		char *next = kasprintf(GFP_KERNEL, "%s/%s", name, i < names->count ? names->name[i] : "nothing");

		if (next)
			fuzz_visit(next, depth - 1);
	}
}

static void __init fuzz_input(void)
{
	/* A page, for the kernel ends the options at the last byte of one. */
	static char options[PAGE_SIZE] = FUZZ_OPTIONS;

	if (fuzz_scanned) {
		set_bit(GD_NEED_PART_SCAN, &fuzz_scanned->state);
		filp_open("/disk", O_RDONLY | O_LARGEFILE, 0);
	} else if (!init_mount("/disk", "/mnt", FUZZ_TYPE, MS_RDONLY, options[0] ? options : NULL)) {
		fuzz_visit("/mnt", 3);
	}
}

static void ring(void)
{
	/* The doorbell comes last. */
	wmb();
	outb(1, DOORBELL);
}

/* Where the crash was: in the traced file system, if it was called there at
 * all, for what is above it is only how the kernel came to complain. */
static void __noreturn fuzz_crashed(u64 vector, const unsigned long *trace, unsigned int count)
{
	unsigned long first = ULONG_MAX, last = 0;
	unsigned int from = 0;

	for (unsigned long *place = __start___sancov_pcs; place < __stop___sancov_pcs; place += 2) {
		first = min(first, place[0]);
		last = max(last, place[0]);
	}
	while (from < count && (trace[from] < first || trace[from] > last + PAGE_SIZE))
		from++;
	if (from == count)
		from = 0;
	report.vector = vector;
	report.rip = count ? trace[from] : 0;
	/* As in kit.c: a panic is not at an instruction, its trace says it all. */
	for (from += vector != PANIC; from < count && report.depth < DEPTH; from++)
		report.trace[report.depth++] = trace[from];
	report.status = CRASH;
	ring();
	for (;;)
		asm volatile("cli; hlt");
}

static unsigned long entries[64];

static int fuzz_died(struct notifier_block *block, unsigned long event, void *data)
{
	const struct die_args *how = data;

	if (event != DIE_OOPS || report.status != RUNNING)
		return NOTIFY_DONE;
	if (!report.words[0]) {
		strscpy(report.words, how->str, sizeof(report.words));
		/* An address follows, which says nothing about the bug. */
		strreplace(report.words, ',', 0);
	}
	report.error = how->err;
	report.rsp = how->regs->sp;
	fuzz_crashed(how->trapnr, entries, stack_trace_save_regs(how->regs, entries, ARRAY_SIZE(entries), 0));
}

static int fuzz_panicked(struct notifier_block *block, unsigned long event, void *data)
{
	if (report.status != RUNNING)
		return NOTIFY_DONE;
	if (!report.words[0])
		strscpy(report.words, data, sizeof(report.words));
	fuzz_crashed(PANIC, entries, stack_trace_save(entries, ARRAY_SIZE(entries), 0));
}

static struct notifier_block death = { .notifier_call = fuzz_died, .priority = INT_MAX };
static struct notifier_block panics = { .notifier_call = fuzz_panicked, .priority = INT_MAX };

/* Reads what the kernel says on its console, for the line that names a bug. */
static void fuzz_heard(struct console *console, const char *text, unsigned int length)
{
	static const char *const marks[] = { "BUG: KASAN: ", "kernel BUG at ", "UBSAN: " };

	if (report.words[0])
		return;
	for (unsigned int i = 0; i < ARRAY_SIZE(marks); i++) {
		const char *found = strnstr(text, marks[i], length);
		unsigned int to = 0;

		if (!found)
			continue;
		found += i ? 0 : strlen("BUG: ");
		while (to < sizeof(report.words) - 1 && found < text + length && *found != '+' && *found != '\n')
			report.words[to++] = *found++;
	}
}

static struct console heard = {
	.name = "fuzz",
	.write = fuzz_heard,
	.flags = CON_ENABLED,
	.index = -1,
};

/* A character on the serial port is two exits to the host or more, and the
 * report of a bug is thousands of them. Nobody reads them there. */
static void __init fuzz_only_hears(void)
{
	struct console *console;

	do {
		console_list_lock();
		for_each_console(console)
			if (console != &heard)
				break;
		console_list_unlock();
	} while (console && !unregister_console(console));
}

static int __init fuzz(void)
{
	u64 turn = 0;
	int failed = fuzz_disk() ?: init_mkdir("/mnt", 0700);

	if (failed) {
		pr_err("fuzz: no disk: %d\n", failed);
		return failed;
	}
	register_console(&heard);
	fuzz_only_hears();
	register_die_notifier(&death);
	atomic_notifier_chain_register(&panic_notifier_list, &panics);
	mail = memremap(MAIL, PAGE_SIZE, MEMREMAP_WB);
	if (!mail)
		return -ENOMEM;
	*mail = (struct fuzz_mail) {
		.order = __pa_symbol(&order),
		.most = MOST,
		.report = __pa_symbol(&report),
		.counters = __pa_symbol(__start___sancov_cntrs),
		.counters_size = __stop___sancov_cntrs - __start___sancov_cntrs,
		.places = __pa_symbol(__start___sancov_pcs),
		.places_size = (void *)__stop___sancov_pcs - (void *)__start___sancov_pcs,
	};
	pr_info("fuzz: %llu edges\n", mail->counters_size);
	/* What the boot left to be freed is freed before the point. */
	rcu_barrier();
	wmb();
	WRITE_ONCE(mail->magic, 0x317a7a7566787600);
	for (;;) {
		/* The point is taken here, where no interrupt is in the way. */
		local_irq_disable();
		if (turn) {
			report.turn = turn;
			report.wrote = 1;
			wmb();
			WRITE_ONCE(report.status, DONE);
			ring();
		}
		while (READ_ONCE(order.turn) == turn)
			cpu_relax();
		rmb();
		turn = order.turn;
		WRITE_ONCE(report.status, RUNNING);
		local_irq_enable();
		fuzz_input();
	}
}
late_initcall(fuzz);
