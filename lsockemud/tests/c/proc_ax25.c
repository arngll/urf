/* SPDX-License-Identifier: ISC */

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <unistd.h>
#include <netax25/ax25.h>
#include <netax25/procutils.h>

#include "programs.h"

static unsigned long long listener_cookie;
static unsigned long long circuit_cookie;
static unsigned long listener_inode;
static unsigned long circuit_inode;

static unsigned long long cookie(int fd)
{
	unsigned long long number = 0;
	socklen_t length = sizeof number;

	checked("getsockopt", getsockopt(fd, SOL_SOCKET, SO_COOKIE, &number, &length));
	return number;
}

static unsigned long inode(int fd)
{
	struct stat status;

	checked("fstat", fstat(fd, &status));
	return status.st_ino;
}

static int bound(void)
{
	struct full_sockaddr_ax25 local = { .fsa_ax25 = { .sax25_family = AF_AX25 } };
	int fd = checked("socket", socket(AF_AX25, SOCK_SEQPACKET, 0));

	encode(&local.fsa_ax25.sax25_call, "KZ2X", 1);
	checked("bind", bind(fd, (const struct sockaddr *)&local, sizeof local));
	return fd;
}

static void magic(unsigned long number)
{
	if (number == listener_cookie)
		printf(" magic=listener");
	else if (number == circuit_cookie)
		printf(" magic=circuit");
	else
		printf(" magic=%lx", number);
}

static unsigned long read_as_hexadecimal(unsigned long number)
{
	char digits[32];

	snprintf(digits, sizeof digits, "%lu", number);
	return strtoul(digits, NULL, 16);
}

static void owner(unsigned long number, unsigned long listener, unsigned long circuit)
{
	if (number == listener)
		printf("inode=listener\n");
	else if (number == circuit)
		printf("inode=circuit\n");
	else
		printf("inode=%lu\n", number);
}

static void file(void)
{
	char line[512];
	char *rest;
	char *last;
	FILE *stream = fopen("/proc/net/ax25", "r");

	if (stream == NULL) {
		perror("fopen");
		exit(1);
	}
	while (fgets(line, sizeof line, stream) != NULL) {
		printf("/proc/net/ax25");
		magic(strtoul(line, &rest, 16));
		last = strrchr(rest, ' ') + 1;
		printf("%.*s", (int)(last - rest), rest);
		owner(strtoul(last, NULL, 10), listener_inode, circuit_inode);
	}
	fclose(stream);
}

static void entry(const char *label, const struct proc_ax25 *ap)
{
	printf("%s", label);
	magic(ap->magic);
	printf(" dev=%s src_addr=%s dest_addr=%s ndigi=%d", ap->dev, ap->src_addr, ap->dest_addr,
	    ap->ndigi);
	for (int i = 0; i < ap->ndigi && i < 8; i++)
		printf(" digi_addr[%d]=%s", i, ap->digi_addr[i]);
	printf(" st=%u vs=%u vr=%u va=%u", ap->st, ap->vs, ap->vr, ap->va);
	printf(" t1timer=%lu t1=%lu t2timer=%lu t2=%lu t3timer=%lu t3=%lu", ap->t1timer, ap->t1,
	    ap->t2timer, ap->t2, ap->t3timer, ap->t3);
	printf(" idletimer=%lu idle=%lu n2count=%u n2=%u rtt=%lu", ap->idletimer, ap->idle,
	    ap->n2count, ap->n2, ap->rtt);
	printf(" window=%u paclen=%u sndq=%u rcvq=%u ", ap->window, ap->paclen, ap->sndq,
	    ap->rcvq);
	owner(ap->inode, read_as_hexadecimal(listener_inode), read_as_hexadecimal(circuit_inode));
}

int main(void)
{
	struct full_sockaddr_ax25 remote = { .fsa_ax25 = { .sax25_family = AF_AX25, .sax25_ndigis = 1 } };
	struct proc_ax25 *list;
	struct proc_ax25 *found;
	int listener = bound();
	int circuit = bound();

	checked("listen", listen(listener, 1));
	encode(&remote.fsa_ax25.sax25_call, "KZ2Y", 0);
	encode(&remote.fsa_digipeater[0], "RELAY", 0);
	checked("connect", connect(circuit, (const struct sockaddr *)&remote, sizeof remote));
	listener_cookie = cookie(listener);
	circuit_cookie = cookie(circuit);
	listener_inode = inode(listener);
	circuit_inode = inode(circuit);

	file();
	list = read_proc_ax25();
	for (struct proc_ax25 *ap = list; ap != NULL; ap = ap->next)
		entry("read_proc_ax25", ap);
	free_proc_ax25(list);
	found = find_link("KZ2X-1", "KZ2Y-0", "ax0");
	if (found == NULL)
		printf("find_link(KZ2X-1, KZ2Y-0, ax0)=(null)\n");
	else
		entry("find_link(KZ2X-1, KZ2Y-0, ax0)", found);
	found = find_link("KZ2X-1", "KZ2Z-0", "ax0");
	if (found == NULL)
		printf("find_link(KZ2X-1, KZ2Z-0, ax0)=(null)\n");
	else
		entry("find_link(KZ2X-1, KZ2Z-0, ax0)", found);
	checked("close", close(circuit));
	checked("close", close(listener));
	return 0;
}
