#define _GNU_SOURCE
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <unistd.h>

#define MAX_CONNS 512
#define BUF_SIZE 1024

struct conn {
    int fd;
    int is_ctrl;
    char buf[BUF_SIZE];
    size_t len;
};

static int set_nonblock(int fd) {
    int fl = fcntl(fd, F_GETFL, 0);
    if (fl < 0) return -1;
    return fcntl(fd, F_SETFL, fl | O_NONBLOCK);
}

static int listen_on(uint32_t addr_host, uint16_t port) {
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0) return -1;
    int one = 1;
    setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof(one));
    struct sockaddr_in sa;
    memset(&sa, 0, sizeof(sa));
    sa.sin_family = AF_INET;
    sa.sin_addr.s_addr = htonl(addr_host);
    sa.sin_port = htons(port);
    if (bind(fd, (struct sockaddr *)&sa, sizeof(sa)) < 0) {
        close(fd);
        return -1;
    }
    if (listen(fd, 256) < 0) {
        close(fd);
        return -1;
    }
    set_nonblock(fd);
    return fd;
}

static void read_tag(char *out, size_t cap) {
    int fd = open("/dev/shm/tag", O_RDONLY);
    if (fd < 0) {
        snprintf(out, cap, "none");
        return;
    }
    ssize_t n = read(fd, out, cap - 1);
    close(fd);
    if (n <= 0) {
        snprintf(out, cap, "none");
        return;
    }
    while (n > 0 && (out[n - 1] == '\n' || out[n - 1] == '\r')) n--;
    out[n] = '\0';
}

static int write_all(int fd, const char *buf, size_t len) {
    size_t off = 0;
    while (off < len) {
        ssize_t n = send(fd, buf + off, len - off, MSG_NOSIGNAL);
        if (n < 0) {
            if (errno == EINTR) continue;
            return -1;
        }
        if (n == 0) return -1;
        off += (size_t)n;
    }
    return 0;
}

static struct conn conns[MAX_CONNS];

/* Takes a socket into the table that main serves; closes it when that is full. */
static int serve(int fd, int is_ctrl) {
    int one = 1;
    set_nonblock(fd);
    setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &one, sizeof(one));
    for (int i = 0; i < MAX_CONNS; i++) {
        if (conns[i].fd < 0) {
            conns[i].fd = fd;
            conns[i].is_ctrl = is_ctrl;
            conns[i].len = 0;
            return 0;
        }
    }
    close(fd);
    return -1;
}

/* Opens a connection outward and serves the other end of it as any caller. */
static int dial(const char *host, int port) {
    struct sockaddr_in sa;
    memset(&sa, 0, sizeof(sa));
    sa.sin_family = AF_INET;
    sa.sin_port = htons((uint16_t)port);
    if (inet_pton(AF_INET, host, &sa.sin_addr) != 1) return -1;
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0) return -1;
    /* Nobody else is served meanwhile. */
    struct timeval most = { .tv_sec = 3 };
    setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &most, sizeof(most));
    if (connect(fd, (struct sockaddr *)&sa, sizeof(sa)) < 0) {
        close(fd);
        return -1;
    }
    return serve(fd, 0);
}

static int handle_line(struct conn *c, const char *line, int loop_fd, long *loop_seq) {
    char tag[64];
    char resp[256];
    read_tag(tag, sizeof(tag));

    if (c->is_ctrl && strncmp(line, "LOOPBACK", 8) == 0) {
        if (loop_fd < 0) {
            snprintf(resp, sizeof(resp), "LOOPBACK_NO_FD\n");
            return write_all(c->fd, resp, strlen(resp));
        }
        (*loop_seq)++;
        char req[64];
        int rlen = snprintf(req, sizeof(req), "ECHO %ld\n", *loop_seq);
        if (write_all(loop_fd, req, (size_t)rlen) < 0) {
            snprintf(resp, sizeof(resp), "LOOPBACK_WRITE_ERR %d\n", errno);
            return write_all(c->fd, resp, strlen(resp));
        }
        /* Poll loop_fd + server side is handled by returning after reading:
           wait — loop_fd connects to our own listening socket! So we must use a
           dedicated loopback echo listener thread or accept+reply inline.
           We handle it via a separate loopback thread below. */
        struct pollfd pfd = { .fd = loop_fd, .events = POLLIN };
        int pr = poll(&pfd, 1, 2000);
        if (pr <= 0) {
            snprintf(resp, sizeof(resp), "LOOPBACK_TIMEOUT\n");
            return write_all(c->fd, resp, strlen(resp));
        }
        char got[128];
        ssize_t n = recv(loop_fd, got, sizeof(got) - 1, 0);
        if (n <= 0) {
            snprintf(resp, sizeof(resp), "LOOPBACK_EOF %d\n", errno);
            return write_all(c->fd, resp, strlen(resp));
        }
        got[n] = '\0';
        char expect[64];
        snprintf(expect, sizeof(expect), "ECHOED %ld\n", *loop_seq);
        if (strcmp(got, expect) == 0) {
            snprintf(resp, sizeof(resp), "LOOPBACK_OK %ld %s\n", *loop_seq, tag);
        } else {
            snprintf(resp, sizeof(resp), "LOOPBACK_MISMATCH %s", got);
        }
        return write_all(c->fd, resp, strlen(resp));
    }

    if (strncmp(line, "PING", 4) == 0) {
        int n = snprintf(resp, sizeof(resp), "PONG %s\n", tag);
        return write_all(c->fd, resp, (size_t)n);
    }
    if (strncmp(line, "KEEP", 4) == 0) {
        /* The machine's own end asks every second whether the other is there. */
        int one = 1;
        setsockopt(c->fd, SOL_SOCKET, SO_KEEPALIVE, &one, sizeof(one));
        setsockopt(c->fd, IPPROTO_TCP, TCP_KEEPIDLE, &one, sizeof(one));
        setsockopt(c->fd, IPPROTO_TCP, TCP_KEEPINTVL, &one, sizeof(one));
        return write_all(c->fd, "KEPT\n", 5);
    }
    char host[64];
    int port;
    if (sscanf(line, "DIAL %63s %d", host, &port) == 2) {
        const char *said = dial(host, port) == 0 ? "DIALED\n" : "NOT DIALED\n";
        return write_all(c->fd, said, strlen(said));
    }
    if (strncmp(line, "WAIT", 4) == 0) {
        int n = snprintf(resp, sizeof(resp), "WAITING %s\n", tag);
        return write_all(c->fd, resp, (size_t)n);
    }
    if (strncmp(line, "GET ", 4) == 0) {
        char body[96];
        int blen = snprintf(body, sizeof(body), "%s\n", tag);
        int n = snprintf(
            resp, sizeof(resp),
            "HTTP/1.1 200 OK\r\nContent-Length: %d\r\nConnection: keep-alive\r\n\r\n%s",
            blen, body
        );
        return write_all(c->fd, resp, (size_t)n);
    }
    return 0;
}

static void run_loopback_echo_server(int lfd) {
    /* Runs in forked child so loopback client in parent never deadlocks on single poll loop. */
    int cfd = accept(lfd, NULL, NULL);
    close(lfd);
    if (cfd < 0) _exit(1);
    char buf[256];
    for (;;) {
        ssize_t n = recv(cfd, buf, sizeof(buf) - 1, 0);
        if (n <= 0) break;
        buf[n] = '\0';
        long seq = 0;
        if (sscanf(buf, "ECHO %ld", &seq) == 1) {
            char out[64];
            int olen = snprintf(out, sizeof(out), "ECHOED %ld\n", seq);
            if (write_all(cfd, out, (size_t)olen) < 0) break;
        }
    }
    close(cfd);
    _exit(0);
}

int main(void) {
    signal(SIGPIPE, SIG_IGN);
    signal(SIGCHLD, SIG_IGN);

    int main_lfd = listen_on(INADDR_ANY, 8080);
    int ctrl_lfd = listen_on(INADDR_LOOPBACK, 8082);
    int loop_lfd = listen_on(INADDR_LOOPBACK, 8081);
    if (main_lfd < 0 || ctrl_lfd < 0 || loop_lfd < 0) {
        perror("listen");
        return 1;
    }

    /* Make loop_lfd blocking in child */
    int fl = fcntl(loop_lfd, F_GETFL, 0);
    fcntl(loop_lfd, F_SETFL, fl & ~O_NONBLOCK);
    pid_t pid = fork();
    if (pid == 0) {
        close(main_lfd);
        close(ctrl_lfd);
        run_loopback_echo_server(loop_lfd);
    }
    close(loop_lfd);

    /* Establish persistent loopback TCP connection before any point is taken */
    int loop_fd = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in lsa;
    memset(&lsa, 0, sizeof(lsa));
    lsa.sin_family = AF_INET;
    lsa.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    lsa.sin_port = htons(8081);
    int one = 1;
    setsockopt(loop_fd, IPPROTO_TCP, TCP_NODELAY, &one, sizeof(one));
    if (connect(loop_fd, (struct sockaddr *)&lsa, sizeof(lsa)) < 0) {
        perror("loopback connect");
        close(loop_fd);
        loop_fd = -1;
    }

    for (int i = 0; i < MAX_CONNS; i++) conns[i].fd = -1;
    long loop_seq = 0;

    for (;;) {
        struct pollfd pfds[MAX_CONNS + 2];
        int map[MAX_CONNS + 2];
        int nfds = 0;
        pfds[nfds].fd = main_lfd;
        pfds[nfds].events = POLLIN;
        map[nfds++] = -1;
        pfds[nfds].fd = ctrl_lfd;
        pfds[nfds].events = POLLIN;
        map[nfds++] = -2;
        for (int i = 0; i < MAX_CONNS; i++) {
            if (conns[i].fd >= 0) {
                pfds[nfds].fd = conns[i].fd;
                pfds[nfds].events = POLLIN;
                map[nfds++] = i;
            }
        }
        int r = poll(pfds, (nfds_t)nfds, 1000);
        if (r <= 0) continue;
        for (int k = 0; k < nfds; k++) {
            if (!(pfds[k].revents & (POLLIN | POLLHUP | POLLERR))) continue;
            int idx = map[k];
            if (idx == -1 || idx == -2) {
                int lfd = (idx == -1) ? main_lfd : ctrl_lfd;
                for (;;) {
                    int cfd = accept(lfd, NULL, NULL);
                    if (cfd < 0) break;
                    serve(cfd, idx == -2);
                }
            } else {
                struct conn *c = &conns[idx];
                if (pfds[k].revents & (POLLERR | POLLHUP)) {
                    /* Drain or close on error */
                }
                ssize_t n = recv(c->fd, c->buf + c->len, sizeof(c->buf) - 1 - c->len, 0);
                if (n <= 0) {
                    if (n < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) continue;
                    close(c->fd);
                    c->fd = -1;
                    continue;
                }
                c->len += (size_t)n;
                c->buf[c->len] = '\0';
                char *start = c->buf;
                char *nl;
                int drop = 0;
                while ((nl = memchr(start, '\n', (size_t)(c->buf + c->len - start))) != NULL) {
                    *nl = '\0';
                    if (nl > start && *(nl - 1) == '\r') *(nl - 1) = '\0';
                    if (handle_line(c, start, loop_fd, &loop_seq) < 0) {
                        drop = 1;
                        break;
                    }
                    start = nl + 1;
                }
                if (drop) {
                    close(c->fd);
                    c->fd = -1;
                } else {
                    size_t rem = (size_t)(c->buf + c->len - start);
                    if (rem > 0 && start != c->buf) memmove(c->buf, start, rem);
                    c->len = rem;
                    if (c->len >= sizeof(c->buf) - 1) {
                        close(c->fd);
                        c->fd = -1;
                    }
                }
            }
        }
    }
}
