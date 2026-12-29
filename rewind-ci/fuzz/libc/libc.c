#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int strncmp(const char *left, const char *right, size_t most)
{
    for (size_t i = 0; i < most; i++) {
        if (left[i] != right[i])
            return (uint8_t)left[i] - (uint8_t)right[i];
        if (!left[i])
            break;
    }
    return 0;
}

int strcmp(const char *left, const char *right)
{
    return strncmp(left, right, SIZE_MAX);
}

char *strchr(const char *text, int byte)
{
    for (;; text++) {
        if (*text == (char)byte)
            return (char *)text;
        if (!*text)
            return NULL;
    }
}

char *strstr(const char *text, const char *part)
{
    size_t length = strlen(part);
    for (;; text++) {
        if (!strncmp(text, part, length))
            return (char *)text;
        if (!*text)
            return NULL;
    }
}

char *strncpy(char *to, const char *from, size_t length)
{
    size_t i = 0;
    for (; i < length && from[i]; i++)
        to[i] = from[i];
    memset(to + i, 0, length - i);
    return to;
}

int atoi(const char *text)
{
    unsigned value = 0;
    while (*text == ' ' || (*text >= '\t' && *text <= '\r'))
        text++;
    int minus = *text == '-';
    if (*text == '-' || *text == '+')
        text++;
    for (; *text >= '0' && *text <= '9'; text++)
        value = value * 10 + (unsigned)(*text - '0');
    return (int)(minus ? -value : value);
}

int snprintf(char *to, size_t room, const char *format, ...)
{
    size_t length = 0;
    va_list values;

    va_start(values, format);
    for (; *format; format++) {
        char digits[12], single[2] = { *format, 0 };
        const char *part = single;
        if (*format == '%') {
            format++;
            if (*format == 's') {
                part = va_arg(values, const char *);
            } else if (*format == 'd' || *format == 'u') {
                unsigned value = va_arg(values, unsigned);
                int minus = *format == 'd' && (int)value < 0;
                char *at = digits + sizeof digits - 1;
                *at = 0;
                value = minus ? -value : value;
                do
                    *--at = (char)('0' + value % 10);
                while (value /= 10);
                if (minus)
                    *--at = '-';
                part = at;
            } else {
                kit_fail("snprintf: not a format it knows");
            }
        }
        for (; *part; part++, length++)
            if (length + 1 < room)
                to[length] = *part;
    }
    va_end(values);
    if (room)
        to[length < room ? length : room - 1] = 0;
    return (int)length;
}
