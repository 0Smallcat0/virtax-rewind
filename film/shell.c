/* The first process of the Linux guest in the film: one shell on a terminal of
 * its own, which talks to the host over one vsock connection. The third disk
 * is mounted at /mnt. */
#define _GNU_SOURCE
#include <fcntl.h>
#include <poll.h>
#include <pty.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <unistd.h>
#include <linux/vm_sockets.h>

#define PORT 5000

static void must(int failed, const char *what)
{
	if (failed) {
		perror(what);
		for (;;)
			pause();
	}
}

static int moved(int from, int to)
{
	char some[4096];
	ssize_t got = read(from, some, sizeof some);

	for (ssize_t at = 0; at < got;) {
		ssize_t put = write(to, some + at, got - at);
		if (put <= 0)
			return 0;
		at += put;
	}
	return got > 0;
}

int main(void)
{
	static const char *const modules[] = {
		"/modules/vsock.ko", "/modules/vmw_vsock_virtio_transport_common.ko",
		"/modules/vmw_vsock_virtio_transport.ko",
	};
	struct sockaddr_vm here = { .svm_family = AF_VSOCK, .svm_cid = VMADDR_CID_ANY, .svm_port = PORT };
	struct winsize size = { .ws_row = 20, .ws_col = 50 };
	int terminal;

	mount("proc", "/proc", "proc", 0, 0);
	mount("dev", "/dev", "devtmpfs", 0, 0);
	mount("tmp", "/tmp", "tmpfs", 0, 0);
	mkdir("/dev/pts", 0755);
	must(mount("pts", "/dev/pts", "devpts", 0, "ptmxmode=0666"), "guest: /dev/pts");
	must(mount("/dev/vdc", "/mnt", "ext4", MS_NOATIME, 0), "guest: /mnt");
	for (int i = 0; i < 3; i++) {
		int module = open(modules[i], O_RDONLY | O_CLOEXEC);

		must(syscall(SYS_finit_module, module, "", 0), modules[i]);
		close(module);
	}
	/* What the kernel says of a wiped disk is not for the slow serial port. */
	int level = open("/proc/sys/kernel/printk", O_WRONLY | O_CLOEXEC);
	must(write(level, "1", 1) != 1, "guest: printk");
	close(level);
	int listener = socket(AF_VSOCK, SOCK_STREAM | SOCK_CLOEXEC, 0);
	must(bind(listener, (void *)&here, sizeof here) || listen(listener, 1), "guest: listen");
	int host = accept4(listener, 0, 0, SOCK_CLOEXEC);
	must(host < 0, "guest: accept");
	pid_t shell = forkpty(&terminal, 0, 0, &size);
	must(shell < 0, "guest: forkpty");
	if (!shell) {
		setenv("PS1", "guest# ", 1);
		setenv("PATH", "/usr/sbin:/usr/bin:/sbin:/bin", 1);
		setenv("HOME", "/tmp", 1);
		execl("/bin/sh", "sh", "-i", (char *)0);
		_exit(1);
	}
	struct pollfd both[] = { { host, POLLIN }, { terminal, POLLIN } };
	for (;;) {
		poll(both, 2, -1);
		if (both[0].revents && !moved(host, terminal))
			break;
		if (both[1].revents && !moved(terminal, host))
			break;
	}
	for (;;)
		pause();
}
