/* lwIP as a device on two networks, with its servers and clients running, and
 * an input as what arrives from the wires.
 *
 * An input is frames, each after two bytes, the lower one first: 11 bits for
 * its length, 4 for the time that passes before it, 1 for the network. The
 * time is nothing or 2^(n-1) steps of 250 ms, with the timers run after each,
 * and all the times of an input together are at most 32 seconds.
 *
 * Nearly all of lwIP is state that outlives a frame: connections and their
 * queues, half-made datagrams, neighbours, leases, transfers, timers. */
#include "kit.h"

#include "lwip/apps/fs.h"
#include "lwip/apps/http_client.h"
#include "lwip/apps/httpd.h"
#include "lwip/apps/lwiperf.h"
#include "lwip/apps/mdns.h"
#include "lwip/apps/netbiosns.h"
#include "lwip/apps/snmp.h"
#include "lwip/apps/snmp_mib2.h"
#include "lwip/apps/tftp_server.h"
#include "lwip/dhcp.h"
#include "lwip/dhcp6.h"
#include "lwip/dns.h"
#include "lwip/etharp.h"
#include "lwip/ethip6.h"
#include "lwip/init.h"
#include "lwip/nd6.h"
#include "lwip/timeouts.h"
#include "netif/ethernet.h"

#include <string.h>

enum { STEP = 250, STEPS = 128, FRAME = 1514 };

static u32_t now;
static struct netif networks[2];

u32_t sys_now(void)
{
    return now;
}

u32_t lwip_fuzz_rand(void)
{
    static u32_t state = 0x2545f491;
    state ^= state << 13;
    state ^= state >> 17;
    state ^= state << 5;
    return state;
}

/* What is sent is read to its last byte, as a device would. */
static err_t transmit(struct netif *netif, struct pbuf *frame)
{
    LWIP_UNUSED_ARG(netif);
    for (; frame; frame = frame->next)
        for (u16_t i = 0; i < frame->len; i++)
            (void)((volatile u8_t *)frame->payload)[i];
    return ERR_OK;
}

static err_t attach(struct netif *netif)
{
    static const u8_t address[6] = { 0x00, 0x23, 0xc1, 0xde, 0xd0, 0x0d };
    netif->name[0] = 'f';
    netif->name[1] = 'z';
    netif->output = etharp_output;
    netif->output_ip6 = ethip6_output;
    netif->linkoutput = transmit;
    netif->mtu = 1500;
    netif->hwaddr_len = sizeof address;
    memcpy(netif->hwaddr, address, sizeof address);
    netif->hwaddr[5] = (u8_t)(netif->hwaddr[5] + (netif - networks));
    netif->flags = NETIF_FLAG_BROADCAST | NETIF_FLAG_ETHARP | NETIF_FLAG_ETHERNET | NETIF_FLAG_IGMP | NETIF_FLAG_MLD6;
    netif_create_ip6_linklocal_address(netif, 1);
    netif_set_ip6_autoconfig_enabled(netif, 1);
    return ERR_OK;
}

/* The web server's page with tags, its script and its form. */
static const char tagged[] = "<html><!--#one--> and <!--#two--><!--#none--></html>";

int fs_open_custom(struct fs_file *file, const char *name)
{
    if (strcmp(name, "/tags.shtml"))
        return 0;
    file->data = tagged;
    file->len = sizeof tagged - 1;
    file->index = file->len;
    file->flags = 0;
    return 1;
}

void fs_close_custom(struct fs_file *file)
{
    LWIP_UNUSED_ARG(file);
}

int fs_read_custom(struct fs_file *file, char *buffer, int count)
{
    LWIP_UNUSED_ARG(file);
    LWIP_UNUSED_ARG(buffer);
    LWIP_UNUSED_ARG(count);
    return FS_READ_EOF;
}

static u16_t insert(int tag, char *to, int room)
{
    static const char *const texts[] = { "1", "a text of some length" };
    int length = (int)strlen(texts[tag]);
    length = LWIP_MIN(length, room);
    memcpy(to, texts[tag], (size_t)length);
    return (u16_t)length;
}

static const char *script(int index, int count, char *names[], char *values[])
{
    LWIP_UNUSED_ARG(index);
    for (int i = 0; i < count; i++)
        if (!strcmp(names[i], "page") && values[i] && !strcmp(values[i], "tags"))
            return "/tags.shtml";
    return "/index.html";
}

err_t httpd_post_begin(void *connection, const char *uri, const char *request, u16_t request_length,
    int content_length, char *response, u16_t response_length, u8_t *window)
{
    LWIP_UNUSED_ARG(connection);
    LWIP_UNUSED_ARG(request);
    LWIP_UNUSED_ARG(request_length);
    LWIP_UNUSED_ARG(content_length);
    LWIP_UNUSED_ARG(window);
    strncpy(response, "/404.html", response_length);
    return strcmp(uri, "/form") ? ERR_VAL : ERR_OK;
}

err_t httpd_post_receive_data(void *connection, struct pbuf *data)
{
    LWIP_UNUSED_ARG(connection);
    pbuf_free(data);
    return ERR_OK;
}

void httpd_post_finished(void *connection, char *response, u16_t response_length)
{
    LWIP_UNUSED_ARG(connection);
    strncpy(response, "/index.html", response_length);
}

/* One file for the TFTP server, of three blocks. */
static struct {
    int at, writing;
} file;

static void *file_open(const char *name, const char *mode, u8_t writing)
{
    LWIP_UNUSED_ARG(mode);
    if (name[0] != 'f')
        return NULL;
    file.at = 0;
    file.writing = writing;
    return &file;
}

static void file_close(void *handle)
{
    LWIP_ASSERT("a file of ours", handle == &file);
}

static int file_read(void *handle, void *to, int length)
{
    LWIP_UNUSED_ARG(handle);
    length = LWIP_MIN(length, 1200 - file.at);
    memset(to, 'x', (size_t)length);
    file.at += length;
    return length;
}

static int file_write(void *handle, struct pbuf *data)
{
    LWIP_UNUSED_ARG(handle);
    file.at += data->tot_len;
    return file.at > 100000 ? -1 : 0;
}

static void file_error(void *handle, int error, const char *words, int length)
{
    LWIP_UNUSED_ARG(handle);
    LWIP_UNUSED_ARG(error);
    for (int i = 0; i < length; i++)
        (void)((volatile const char *)words)[i];
}

/* What the clients get back. */
static void resolved(const char *name, const ip_addr_t *address, void *argument)
{
    LWIP_UNUSED_ARG(name);
    LWIP_UNUSED_ARG(address);
    LWIP_UNUSED_ARG(argument);
}

static err_t fetched(void *argument, struct altcp_pcb *connection, struct pbuf *data, err_t error)
{
    LWIP_UNUSED_ARG(argument);
    LWIP_UNUSED_ARG(error);
    if (data) {
        altcp_recved(connection, data->tot_len);
        pbuf_free(data);
    }
    return ERR_OK;
}

static void answered(struct mdns_answer *answer, const char *text, int length, int flags, void *argument)
{
    LWIP_UNUSED_ARG(answer);
    LWIP_UNUSED_ARG(flags);
    LWIP_UNUSED_ARG(argument);
    for (int i = 0; i < length; i++)
        (void)((volatile const char *)text)[i];
}

static void described(struct mdns_service *service, void *argument)
{
    LWIP_UNUSED_ARG(argument);
    mdns_resp_add_service_txtitem(service, "path=/", 6);
}

void target_start(void)
{
    static const tCGI scripts[] = { { "/script", script } };
    static const char *tags[] = { "one", "two" };
    static const struct tftp_context files = { file_open, file_close, file_read, file_write, file_error };
    static httpc_connection_t request;
    static u8_t contact[16] = "nobody";
    static u16_t contact_length = 6;
    struct eth_addr peer_hardware = ETH_ADDR(0x28, 0x00, 0x00, 0x22, 0x2b, 0x38);
    ip4_addr_t address, mask, gateway;
    ip_addr_t peer;
    httpc_state_t *fetch;
    u8_t search;

    heap_start();
    lwip_init();
    IP4_ADDR(&address, 172, 30, 115, 84);
    IP4_ADDR(&mask, 255, 255, 255, 0);
    IP4_ADDR(&gateway, 172, 30, 115, 1);
    IP_ADDR4(&peer, 172, 30, 115, 37);
    netif_add(&networks[0], &address, &mask, &gateway, NULL, attach, ethernet_input);
    netif_add(&networks[1], IP4_ADDR_ANY4, IP4_ADDR_ANY4, IP4_ADDR_ANY4, NULL, attach, ethernet_input);
    netif_set_default(&networks[0]);
    for (int i = 0; i < 2; i++) {
        netif_set_link_up(&networks[i]);
        netif_set_up(&networks[i]);
    }
    etharp_add_static_entry(ip_2_ip4(&peer), &peer_hardware);
    etharp_add_static_entry(&gateway, &peer_hardware);
    nd6_tmr();

    http_set_cgi_handlers(scripts, LWIP_ARRAYSIZE(scripts));
    http_set_ssi_handler(insert, tags, LWIP_ARRAYSIZE(tags));
    httpd_init();
    lwiperf_start_tcp_server_default(NULL, NULL);
    snmp_mib2_set_syscontact(contact, &contact_length, sizeof contact);
    snmp_init();
    netbiosns_init();
    netbiosns_set_name("DEVICE");
    tftp_init_server(&files);
    mdns_resp_init();
    mdns_resp_add_netif(&networks[0], "device");
    mdns_resp_add_service(&networks[0], "web", "_http", DNSSD_PROTO_TCP, 80, described, NULL);
    mdns_search_service(NULL, "_ipp", DNSSD_PROTO_TCP, &networks[0], answered, NULL, &search);

    dhcp_start(&networks[1]);
    dhcp6_enable_stateless(&networks[1]);
    dns_setserver(0, netif_ip_gw4(&networks[0]));
    dns_gethostbyname("a.example", &peer, resolved, NULL);
    IP_ADDR4(&peer, 172, 30, 115, 37);
    request.result_fn = NULL;
    httpc_get_file(&peer, 80, "/", &request, fetched, NULL, &fetch);
}

void target_input(const uint8_t *input, size_t length)
{
    size_t at = 0;
    unsigned left = STEPS;

    while (at + 2 <= length) {
        unsigned head = input[at] | (unsigned)input[at + 1] << 8;
        size_t size = head & 0x7ff;
        unsigned wait = head >> 11 & 15, steps = wait ? 1u << (wait - 1) : 0;
        struct netif *netif = &networks[head >> 15];

        at += 2;
        for (steps = LWIP_MIN(steps, left), left -= steps; steps; steps--) {
            now += STEP;
            sys_check_timeouts();
        }
        size = LWIP_MIN(size, LWIP_MIN(length - at, FRAME));
        if (!size)
            continue;
        struct pbuf *frame = pbuf_alloc(PBUF_RAW, (u16_t)size, PBUF_RAM);
        if (!frame)
            return;
        memcpy(frame->payload, input + at, size);
        at += size;
        if (netif->input(frame, netif) != ERR_OK)
            pbuf_free(frame);
        sys_check_timeouts();
    }
}
