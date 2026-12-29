/* lwIP on the fuzzer's kit: an assertion that fails is a crash. */
#pragma once
#include "kit.h"

#define LWIP_PLATFORM_DIAG(words) do { } while (0)
#define LWIP_PLATFORM_ASSERT(words) kit_fail(words)
#define LWIP_NO_CTYPE_H 1
#define LWIP_NO_INTTYPES_H 1
#define X8_F "02x"
#define U16_F "u"
#define S16_F "d"
#define X16_F "x"
#define U32_F "u"
#define S32_F "d"
#define X32_F "x"
#define SZT_F "lu"
