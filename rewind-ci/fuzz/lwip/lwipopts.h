/* The options of lwIP's own test/fuzz, with more of its parts turned on, all
 * memory from a heap that faults on a stray access, and the numbers a peer
 * would have to guess made known, so that an input can answer to them. */
#pragma once
#include "heap.h"

#define NO_SYS 1
#define LWIP_NETCONN 0
#define LWIP_SOCKET 0
#define SYS_LIGHTWEIGHT_PROT 0

/* Exact to the byte: nothing is rounded up. */
#define MEM_ALIGNMENT 1
#define MEM_CUSTOM_ALLOCATOR 1
#define MEM_CUSTOM_MALLOC heap_alloc
#define MEM_CUSTOM_CALLOC heap_zeroed
#define MEM_CUSTOM_FREE heap_free
#define MEMP_MEM_MALLOC 1

#define LWIP_RAND_FOR_FUZZ
#define LWIP_HOOK_TCP_ISN(local_ip, local_port, remote_ip, remote_port) ((u32_t)0x1000)
#define DHCP_CREATE_RAND_XID 0
#define LWIP_DNS_SECURE 0

#define CHECKSUM_CHECK_IP 0
#define CHECKSUM_CHECK_UDP 0
#define CHECKSUM_CHECK_TCP 0
#define CHECKSUM_CHECK_ICMP 0
#define CHECKSUM_CHECK_ICMP6 0

#define LWIP_IPV6 1
#define IPV6_FRAG_COPYHEADER 1
#define LWIP_IPV6_DUP_DETECT_ATTEMPTS 0
#define LWIP_IPV6_DHCP6 1
#define LWIP_DHCP 1
#define LWIP_AUTOIP 1
#define LWIP_DHCP_AUTOIP_COOP 1
#define LWIP_IGMP 1
#define LWIP_DNS 1
#define LWIP_ALTCP 1
#define ETHARP_SUPPORT_STATIC_ENTRIES 1

/* The segment and the windows of TCP stay at lwIP's defaults. */
#define TCP_LISTEN_BACKLOG 1
#define LWIP_TCP_SACK_OUT 1
#define LWIP_TCP_TIMESTAMPS 1

#define LWIP_NUM_NETIF_CLIENT_DATA 2
#define LWIP_SNMP 1
#define MIB2_STATS 1
#define LWIP_MDNS_RESPONDER 1
#define MDNS_MAX_SERVICES 2
#define LWIP_NETBIOS_RESPOND_NAME_QUERY 1
#define LWIP_HTTPD_CGI 1
#define LWIP_HTTPD_SSI 1
#define LWIP_HTTPD_SUPPORT_POST 1
#define LWIP_HTTPD_CUSTOM_FILES 1
#define LWIP_HTTPD_DYNAMIC_HEADERS 1
