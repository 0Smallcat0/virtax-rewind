// Reads every block of each disk named, past any cache, and prints for each
// 4 MiB of it its number and what it holds: "nothing", or its SHA-256. Fails if
// a block cannot be read.
//   gcc -O2 -static blocks.c -lcrypto
#define _GNU_SOURCE
#include <fcntl.h>
#include <linux/fs.h>
#include <openssl/sha.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <unistd.h>

enum { PIECE = 4 << 20, READERS = 4 };

static int disk;
static unsigned long long size;
static atomic_ullong next;
static unsigned char (*held)[SHA256_DIGEST_LENGTH];
static unsigned char *empty;

static void *reader(void *unused) {
    unsigned char *piece;
    (void)unused;
    if (posix_memalign((void **)&piece, 4096, PIECE))
        exit(1);
    for (;;) {
        unsigned long long n = atomic_fetch_add(&next, 1), at = n * PIECE;
        size_t want, got = 0;
        if (at >= size)
            break;
        want = size - at < PIECE ? size - at : PIECE;
        while (got < want) {
            ssize_t some = pread(disk, piece + got, want - got, at + got);
            if (some <= 0) {
                perror("a block is not read");
                exit(1);
            }
            got += some;
        }
        // Whether all of it is zero: the first byte is, and each is the one before.
        empty[n] = !piece[0] && !memcmp(piece, piece + 1, want - 1);
        if (!empty[n])
            SHA256(piece, want, held[n]);
    }
    free(piece);
    return NULL;
}

int main(int count, char **names) {
    for (int i = 1; i < count; i++) {
        pthread_t readers[READERS];
        unsigned long long pieces;
        const char *name = strrchr(names[i], '/') ? strrchr(names[i], '/') + 1 : names[i];
        disk = open(names[i], O_RDONLY | O_DIRECT);
        if (disk < 0 || ioctl(disk, BLKGETSIZE64, &size)) {
            perror(names[i]);
            return 1;
        }
        pieces = (size + PIECE - 1) / PIECE;
        held = calloc(pieces, sizeof *held);
        empty = calloc(pieces, 1);
        if (!held || !empty)
            return 1;
        atomic_store(&next, 0);
        for (int r = 0; r < READERS; r++)
            if (pthread_create(&readers[r], NULL, reader, NULL))
                return 1;
        for (int r = 0; r < READERS; r++)
            pthread_join(readers[r], NULL);
        printf("%s of %llu sectors\n", name, size / 512);
        for (unsigned long long n = 0; n < pieces; n++) {
            printf("%s %llu ", name, n);
            if (empty[n]) {
                puts("nothing");
                continue;
            }
            for (int b = 0; b < SHA256_DIGEST_LENGTH; b++)
                printf("%02x", held[n][b]);
            putchar('\n');
        }
        free(held);
        free(empty);
        close(disk);
    }
    return fflush(stdout) ? 1 : 0;
}
