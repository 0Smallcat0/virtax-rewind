/* The first process of a Linux guest that is rewound. It keeps its devices
 * busy all the time and checks every answer: one process writes a file in
 * memory, reads the second disk past the page cache, sleeps on a timer and
 * counts; two more read that disk without a pause, so that requests are in
 * flight at nearly every moment the machine may be held at; one writes files
 * on the third disk's ext4, syncs them, has them read back from the disk, and
 * wipes that whole disk under the mounted file system when the host orders
 * it. With more than one processor two threads, each on its own, hand a page
 * to each other that one of them maps anew every time, which asks the other
 * processor to forget where it was. One answers whoever connects over vsock,
 * a process for each connection: with a chain that every word it is sent
 * changes, or with numbers without end. One more, ahead of all others, looks every
 * 10 ms whether each of them got on, and says of one that has not for LATE
 * where it sleeps and how long it waited for a processor. What they saw is on
 * one page of memory, whose address is printed.
 * With "bench" on the kernel's command line it is still but for its timer,
 * waits for a number of pages to write, and then reads its disk once. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/mount.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>
#include <linux/fs.h>
#include <linux/futex.h>
#include <linux/vm_sockets.h>
#include <x86intrin.h>

#define PAGE 4096
#define KEY 0x9e3779b97f4a7c15ull
#define READERS 2

/* What the host reads; rewind_linux_test.rs has the same places. */
enum { MAGIC, SELF, COUNT, ERRORS, CODE, MONOTONIC, BOOTTIME, TSC, WAKES, READS, READER,
       WRITER = READER + READERS, ORDER, WIPED, WORK, WROTE, DONE, PAIRS, HUNG };
#define MOST 8192
#define PORT 5000
/* In ns, twice what the host allows. To say it takes the only processor of a
 * guest some 50 ms, so it is not said of one the host still waits for; and the
 * time counts from before the point the guest went back to. */
#define LATE 200000000ull
enum { ANSWERS = 1, NUMBERS };

static volatile uint64_t *mail;

static void wrong(int code, uint64_t detail)
{
	if (!__atomic_fetch_add(&mail[ERRORS], 1, __ATOMIC_SEQ_CST))
		mail[CODE] = code;
	printf("guest: check %d failed, %#llx, errno %d\n", code, (unsigned long long)detail, errno);
}

static uint64_t now(clockid_t clock)
{
	struct timespec t;

	clock_gettime(clock, &t);
	return t.tv_sec * 1000000000ull + t.tv_nsec;
}

static void *pages(size_t size)
{
	void *at = mmap(0, size, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);

	if (at == MAP_FAILED || mlock(at, size)) {
		perror("guest: memory");
		exit(1);
	}
	return at;
}

static uint64_t physical(volatile void *at)
{
	uint64_t entry = 0;
	int map = open("/proc/self/pagemap", O_RDONLY);

	if (map < 0 || pread(map, &entry, 8, (uintptr_t)at / PAGE * 8) != 8)
		perror("guest: pagemap");
	close(map);
	return entry >> 63 ? (entry & ((1ull << 55) - 1)) * PAGE : 0;
}

static void check_disk(int disk, uint64_t *into, uint64_t at, size_t size, int code)
{
	if (pread(disk, into, size, at) != (ssize_t)size) {
		wrong(code, at);
		return;
	}
	for (size_t i = 0; i < size / 8; i++)
		if (into[i] != ((at + i * 8) ^ KEY)) {
			wrong(code + 1, at + i * 8);
			return;
		}
}

static void reader(int which, int disk, uint64_t size)
{
	uint64_t *into = pages(65536), at = size / READERS * which;

	for (;;) {
		memset(into, 0, 65536);
		check_disk(disk, into, at, 65536, 10);
		at = (at + 65536) % size;
		mail[READER + which]++;
	}
}

static void wipe(void)
{
	const size_t size = 1 << 20;
	char *zeros = pages(size);
	int disk = open("/dev/vdc", O_WRONLY | O_DIRECT | O_SYNC);

	while (disk >= 0 && write(disk, zeros, size) == (ssize_t)size)
		;
	printf("guest: wiped its disk\n");
	mail[WIPED]++;
	for (;;)
		pause();
}

static void writer(void)
{
	static uint64_t wrote[16384], back[16384];
	char path[32], other[32];

	for (uint64_t round = 1;; round++) {
		if (mail[ORDER])
			wipe();
		snprintf(path, sizeof path, "/mnt/file%llu", (unsigned long long)round % 7);
		snprintf(other, sizeof other, "/mnt/dir%llu", (unsigned long long)round % 5);
		if (rmdir(other) && errno != ENOENT)
			wrong(40, round);
		if (mkdir(other, 0700))
			wrong(41, round);
		for (int i = 0; i < 16384; i++)
			wrote[i] = round * KEY - i;
		int file = open(path, O_RDWR | O_CREAT | O_TRUNC, 0600);
		if (file < 0 || write(file, wrote, sizeof wrote) != sizeof wrote || fsync(file) ||
		    posix_fadvise(file, 0, 0, POSIX_FADV_DONTNEED) ||
		    pread(file, back, sizeof back, 0) != sizeof back || memcmp(wrote, back, sizeof back))
			wrong(42, round);
		close(file);
		mail[WRITER]++;
	}
}

static void answers(int host)
{
	uint64_t chain = 0, word;
	ssize_t got;

	while ((got = recv(host, &word, sizeof word, MSG_WAITALL)) == sizeof word) {
		chain = (chain ^ word) * KEY + 1;
		if (send(host, &chain, sizeof chain, 0) != sizeof chain)
			wrong(73, word);
	}
	if (got)
		wrong(74, got);
	__atomic_fetch_add(&mail[HUNG], 1, __ATOMIC_SEQ_CST);
}

static void numbers(int host)
{
	static uint64_t some[4096];
	uint64_t next = 0;

	do
		for (int i = 0; i < 4096; i++)
			some[i] = next++ ^ KEY;
	while (send(host, some, sizeof some, 0) == sizeof some);
}

/* Before anything is printed for the host: the kernel says a line itself. */
static void load(void)
{
	static const char *const modules[] = {
		"/modules/vsock.ko", "/modules/vmw_vsock_virtio_transport_common.ko",
		"/modules/vmw_vsock_virtio_transport.ko",
	};

	for (int i = 0; i < 3; i++) {
		int module = open(modules[i], O_RDONLY);

		if (syscall(SYS_finit_module, module, "", 0))
			wrong(70, i);
		close(module);
	}
}

static void talker(void)
{
	struct sockaddr_vm here = { .svm_family = AF_VSOCK, .svm_cid = VMADDR_CID_ANY, .svm_port = PORT };

	signal(SIGCHLD, SIG_IGN);
	signal(SIGPIPE, SIG_IGN);
	int listener = socket(AF_VSOCK, SOCK_STREAM, 0);
	if (bind(listener, (void *)&here, sizeof here) || listen(listener, 8))
		wrong(71, PORT);
	for (;;) {
		int host = accept(listener, 0, 0);
		uint64_t what;

		if (host < 0) {
			wrong(72, 0);
			pause();
		}
		if (!fork()) {
			close(listener);
			if (recv(host, &what, sizeof what, MSG_WAITALL) == sizeof what) {
				if (what == ANSWERS)
					answers(host);
				else
					numbers(host);
			}
			exit(0);
		}
		close(host);
	}
}

/* Whose turn it is with the page: odd, the reader's. */
static uint32_t turn;
static volatile uint64_t *handed;

static void say(const char *path)
{
	char text[1024];
	int file = open(path, O_RDONLY);
	ssize_t got = file < 0 ? 0 : read(file, text, sizeof text - 1);

	if (file >= 0)
		close(file);
	text[got > 0 ? got : 0] = 0;
	for (char *at = text; *at; at++)
		if (*at == '\n')
			*at = ' ';
	printf("guest:   %s: %s\n", path, text);
}

struct watched {
	const char *name;
	int word;
	pid_t pid;
	uint64_t seen, since;
	int said;
};

static void watch(struct watched *all, int count)
{
	struct sched_param first = { .sched_priority = 50 };
	struct timespec tick = { 0, 10000000 };
	uint64_t before = now(CLOCK_MONOTONIC);

	if (sched_setscheduler(0, SCHED_FIFO, &first))
		wrong(60, 0);
	for (int i = 0; i < count; i++)
		all[i].since = before;
	for (;;) {
		nanosleep(&tick, 0);
		uint64_t at = now(CLOCK_MONOTONIC);
		if (at - before > 50000000)
			printf("guest: the watch slept %llu us\n", (unsigned long long)(at - before) / 1000);
		before = at;
		for (int i = 0; i < count; i++) {
			struct watched *one = &all[i];
			uint64_t seen = mail[one->word];
			char path[64];

			if (seen != one->seen) {
				if (one->said)
					printf("guest: %s was late by %llu us\n", one->name,
					       (unsigned long long)(at - one->since) / 1000);
				one->seen = seen;
				one->since = at;
				one->said = 0;
			}
			if (one->said || at - one->since < LATE || mail[ORDER])
				continue;
			one->said = 1;
			printf("guest: %s is late, at %llu\n", one->name, (unsigned long long)seen);
			for (int part = 0; part < 3; part++) {
				static const char *const parts[] = { "stat", "schedstat", "stack" };

				snprintf(path, sizeof path, "/proc/%d/%s", one->pid, parts[part]);
				say(path);
			}
			say("/proc/stat");
		}
	}
}

static void on_processor(int which)
{
	cpu_set_t set;

	CPU_ZERO(&set);
	CPU_SET(which, &set);
	if (sched_setaffinity(0, sizeof set, &set))
		wrong(50, which);
}

static void next_turn(void)
{
	__atomic_add_fetch(&turn, 1, __ATOMIC_SEQ_CST);
	syscall(SYS_futex, &turn, FUTEX_WAKE_PRIVATE, INT_MAX, 0, 0, 0);
}

/* Looks for a while before it sleeps, so that the other thread finds this
 * processor at work in one round and idle in another. */
static void await_turn(uint32_t mine, uint64_t round)
{
	uint32_t seen;

	for (uint64_t i = 0; i < round % 4 * 2000; i++)
		if (__atomic_load_n(&turn, __ATOMIC_SEQ_CST) % 2 == mine)
			return;
	while ((seen = __atomic_load_n(&turn, __ATOMIC_SEQ_CST)) % 2 != mine)
		syscall(SYS_futex, &turn, FUTEX_WAIT_PRIVATE, seen, 0, 0, 0);
}

static void *pair_reader(void *last)
{
	on_processor((int)(intptr_t)last);
	for (uint64_t round = 1;; round++) {
		await_turn(1, round);
		if (*handed != round)
			wrong(51, *handed);
		next_turn();
	}
	return 0;
}

static void pair(int processors)
{
	struct timespec tick = { 0, 200000 };
	pthread_t thread;

	on_processor(0);
	handed = mmap(0, PAGE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
	if (handed == MAP_FAILED ||
	    pthread_create(&thread, 0, pair_reader, (void *)(intptr_t)(processors - 1)))
		wrong(52, processors);
	for (uint64_t round = 1;; round++) {
		if (madvise((void *)handed, PAGE, MADV_DONTNEED) || *handed)
			wrong(53, round);
		*handed = round;
		next_turn();
		await_turn(0, round);
		mail[PAIRS]++;
		nanosleep(&tick, 0);
	}
}

static void bench(int disk)
{
	char *into = pages(MOST * (size_t)PAGE);
	uint64_t *sector = pages(PAGE);

	for (uint64_t round = 1;; round++) {
		uint64_t count;

		while (!(count = __atomic_load_n(&mail[WORK], __ATOMIC_ACQUIRE)))
			_mm_pause();
		/* An odd step reaches every page once, none next to the last. */
		/* The film's counter asks for the pages alone, as the times of the
		 * rate proof end before the disk is read. */
		for (uint64_t i = 0; i < (uint32_t)count; i++)
			*(uint64_t *)(into + i * 4099 % MOST * PAGE) += round;
		__atomic_store_n(&mail[WROTE], count, __ATOMIC_RELEASE);
		if (!(count >> 32))
			check_disk(disk, sector, 0, PAGE, 50);
		mail[WORK] = 0;
		__atomic_store_n(&mail[DONE], count, __ATOMIC_RELEASE);
	}
}

static int benched(void)
{
	char line[1024] = { 0 };
	int file = open("/proc/cmdline", O_RDONLY);

	if (file < 0 || read(file, line, sizeof line - 1) < 0)
		perror("guest: cmdline");
	close(file);
	return strstr(line, " bench") != 0;
}

static void put(const char *path, const char *text)
{
	int file = open(path, O_WRONLY);

	if (file < 0 || write(file, text, strlen(text)) < 0)
		perror(path);
	close(file);
}

int main(void)
{
	uint64_t size = 0, random = 1, last[3] = { 0 };
	static uint64_t wrote[8192], back[8192];
	int file, disk;

	mount("proc", "/proc", "proc", 0, 0);
	mount("dev", "/dev", "devtmpfs", 0, 0);
	mount("tmp", "/tmp", "tmpfs", 0, 0);
	if (!freopen("/dev/console", "w", stdout) || !freopen("/dev/console", "w", stderr))
		return 1;
	setvbuf(stdout, 0, _IOLBF, 0);
	put("/proc/sys/vm/compact_unevictable_allowed", "0");
	int still = benched();
	if (!still && mount("/dev/vdc", "/mnt", "ext4", 0, 0))
		perror("guest: /mnt");
	mail = pages(PAGE);
	mail[SELF] = physical(mail);
	disk = open("/dev/vdb", O_RDONLY | O_DIRECT);
	file = open("/tmp/file", O_RDWR | O_CREAT, 0600);
	if (disk < 0 || file < 0 || ioctl(disk, BLKGETSIZE64, &size) || !mail[SELF]) {
		perror("guest: start");
		pause();
	}
	if (!still)
		load();
	int processors = sysconf(_SC_NPROCESSORS_ONLN);
	struct watched all[] = {
		{ "main", COUNT, getpid() }, { "reader 0", READER }, { "reader 1", READER + 1 },
		{ "writer", WRITER }, { "pair", PAIRS },
	};
	for (int i = 0; i < READERS && !still; i++)
		if (!(all[1 + i].pid = fork()))
			reader(i, disk, size);
	if (!still && !(all[3].pid = fork()))
		writer();
	if (!still && processors > 1 && !(all[4].pid = fork()))
		pair(processors);
	if (!still && !fork())
		talker();
	if (!still && !fork())
		watch(all, processors > 1 ? 5 : 4);
	uint64_t *into = pages(16384);
	mail[MAGIC] = KEY;
	printf("guest: up, its page is at %#llx\n", (unsigned long long)mail[SELF]);
	printf("guest: %d processors\n", processors);
	if (still)
		bench(disk);
	for (uint64_t round = 1;; round++) {
		uint64_t times[3];
		struct timespec tick = { 0, 1000000 };

		for (int i = 0; i < 8192; i++)
			wrote[i] = round * KEY + i;
		if (pwrite(file, wrote, sizeof wrote, 0) != sizeof wrote ||
		    pread(file, back, sizeof back, 0) != sizeof back || memcmp(wrote, back, sizeof back))
			wrong(1, round);
		random = random * 6364136223846793005ull + 1442695040888963407ull;
		memset(into, 0, 16384);
		check_disk(disk, into, (random >> 33) % (size / 16384) * 16384, 16384, 20);
		mail[READS]++;
		uint64_t before = now(CLOCK_MONOTONIC);
		if (nanosleep(&tick, 0))
			wrong(2, round);
		times[0] = now(CLOCK_MONOTONIC);
		times[1] = now(CLOCK_BOOTTIME);
		times[2] = __rdtsc();
		if (times[0] < before + 1000000)
			wrong(3, times[0] - before);
		mail[WAKES]++;
		for (int i = 0; i < 3; i++) {
			if (times[i] < last[i])
				wrong(30 + i, last[i] - times[i]);
			mail[MONOTONIC + i] = last[i] = times[i];
		}
		if (round % 64 == 0 && physical(mail) != mail[SELF])
			wrong(4, physical(mail));
		if (round % 2 == 0)
			printf("guest: round %llu\n", (unsigned long long)round);
		__atomic_store_n(&mail[COUNT], round, __ATOMIC_SEQ_CST);
	}
}
