/* The part of a libc that targets ask for; memcpy and its kind are the kit's. */
#pragma once
#include "kit.h"

int strcmp(const char *left, const char *right);
int strncmp(const char *left, const char *right, size_t most);
char *strchr(const char *text, int byte);
char *strstr(const char *text, const char *part);
char *strncpy(char *to, const char *from, size_t length);
